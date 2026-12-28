//! Services shared by every command.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use rove_fs::{FsId, FsSessions, LocalFs, TransferQueue};
use rove_kernel::{Disposer, Runtime};
use rove_session::SessionManager;
use rove_ssh::{Forwards, HostKeyPrompts, SshConnection, SshConnector};
use rove_vault::{LockState, Vault};

use crate::error::CommandError;

/// Handles to the profile's services, resolved once at startup.
pub struct AppState {
    /// Session table.
    pub sessions: Arc<SessionManager>,
    /// Host and secret storage.
    pub vault: Arc<Vault>,
    /// SSH terminal provider.
    pub ssh: Arc<SshConnector>,
    /// Pending host key confirmations.
    pub prompts: Arc<HostKeyPrompts>,
    /// Running port forwards.
    pub forwards: Arc<Forwards>,
    /// Open file systems (SFTP sessions).
    pub fs_sessions: Arc<FsSessions>,
    /// Underlying SSH connections associated with open SFTP file system handles.
    pub fs_connections: Mutex<HashMap<FsId, Arc<SshConnection>>>,
    /// Local copies and watchers for files opened in an external editor.
    pub external_edits: crate::external_edit::ExternalEditManager,
    /// Whether the UI has unsaved in-memory file drafts.
    pub external_edit_dirty: AtomicBool,
    /// File transfer queue.
    pub transfers: Arc<TransferQueue>,
    /// Native document copies and their upload lifetimes.
    pub mobile_files: Arc<crate::mobile_files::MobileFiles>,
    /// This device's file system.
    pub local_fs: Arc<LocalFs>,
    /// Durable event journal.
    pub journal: Arc<dyn rove_journal::JournalStore>,
    /// Durable, device-local operations tasks and their global worker budget.
    pub ops: Arc<rove_ops::OpsSupervisor>,
    pub tailscale: Arc<dyn rove_tailscale::TailnetService>,
    /// Serializes device identity and connection lifecycle changes.
    pub tailscale_lock: tokio::sync::Mutex<()>,
    /// Local PTY provider.
    #[cfg(desktop)]
    pub pty: Arc<rove_pty::LocalTerminals>,
    /// Local host status provider.
    #[cfg(desktop)]
    pub local_monitor: Arc<rove_pty::LocalMonitor>,
    /// Running AI sessions.
    pub ai: crate::commands::ai::AiSessions,
    /// Access for agents the user runs on their own, while it is on.
    pub external: crate::commands::external::ExternalAccess,
    /// Held while a sync round runs, so rounds never overlap.
    pub sync_lock: tokio::sync::Mutex<()>,
    /// Verified pending update and check lock.
    pub updates: crate::commands::update::UpdateState,
    /// Guards shutdown so restart and exit paths unload services at most once.
    pub shutting_down: AtomicBool,
    /// Plugin runtime and app-level registrations; taken on exit to unload plugins in order.
    pub lifetime: Mutex<Option<(Runtime, Vec<Disposer>)>>,
}

impl AppState {
    /// Resolves services from the booted runtime.
    pub fn new(
        runtime: Runtime,
        data_dir: &Path,
        staging_root: PathBuf,
    ) -> Result<Self, CommandError> {
        let ctx = runtime.context().clone();
        let journal = ctx.require::<dyn rove_journal::JournalStore>()?;
        let external_edits = crate::external_edit::ExternalEditManager::new(data_dir);
        let ai = crate::commands::ai::AiSessions::new(data_dir, journal.clone())
            .map_err(|error| CommandError::new("app.io", error.to_string()))?;
        Ok(Self {
            sessions: ctx.require::<SessionManager>()?,
            vault: ctx.require::<Vault>()?,
            ssh: ctx.require::<SshConnector>()?,
            prompts: ctx.require::<HostKeyPrompts>()?,
            forwards: ctx.require::<Forwards>()?,
            fs_sessions: ctx.require::<FsSessions>()?,
            fs_connections: Mutex::new(HashMap::new()),
            external_edits,
            external_edit_dirty: AtomicBool::new(false),
            transfers: ctx.require::<TransferQueue>()?,
            mobile_files: Arc::new(crate::mobile_files::MobileFiles::new(staging_root)),
            local_fs: ctx.require::<LocalFs>()?,
            journal,
            ops: ctx.require::<rove_ops::OpsSupervisor>()?,
            tailscale: ctx.require::<dyn rove_tailscale::TailnetService>()?,
            tailscale_lock: tokio::sync::Mutex::new(()),
            ai,
            external: crate::commands::external::ExternalAccess::new(data_dir),
            #[cfg(desktop)]
            pty: ctx.require::<rove_pty::LocalTerminals>()?,
            #[cfg(desktop)]
            local_monitor: ctx.require::<rove_pty::LocalMonitor>()?,
            sync_lock: tokio::sync::Mutex::new(()),
            updates: crate::commands::update::UpdateState::default(),
            shutting_down: AtomicBool::new(false),
            lifetime: Mutex::new(Some((runtime, Vec::new()))),
        })
    }

    /// Unlocks the vault on behalf of a user action unless it is already unlocked. The platform
    /// store may prompt, so this runs on a blocking thread.
    pub async fn ensure_unlocked(&self) -> Result<(), CommandError> {
        if self.vault.lock_state() == LockState::Unlocked {
            return Ok(());
        }
        let vault = self.vault.clone();
        let state = tauri::async_runtime::spawn_blocking(move || vault.unlock())
            .await
            .map_err(|error| CommandError::new("app.task", error.to_string()))?;
        match state {
            LockState::Unlocked => Ok(()),
            LockState::Locked { reason } => Err(CommandError {
                code: "vault.locked",
                message: "vault is locked".into(),
                detail: serde_json::to_value(reason).ok(),
            }),
        }
    }
}
