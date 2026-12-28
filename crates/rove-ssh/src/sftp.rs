//! SFTP as a [`FileSystem`], on a channel of a shared [`SshConnection`](crate::SshConnection).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rove_fs::{DirEntry, EntryKind, FileSystem, FsError, FsReader, FsWriter, Metadata};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio_util::sync::CancellationToken;

use crate::connection::{ChannelLease, SshConnection};
use crate::shell_options::posix_single_quote;
use crate::SshError;

/// An SFTP session. Keeps its connection open until dropped.
pub struct SftpFs {
    session: SftpSession,
    label: String,
    lease: ChannelLease,
}

impl SftpFs {
    pub(crate) fn new(session: SftpSession, label: String, lease: ChannelLease) -> Self {
        Self {
            session,
            label,
            lease,
        }
    }

    /// Underlying pooled SSH connection backing this SFTP session.
    pub fn connection(&self) -> &Arc<SshConnection> {
        self.lease.connection()
    }
}

/// Outcome of attempting fast removal via SSH `rm -rf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastRemoveOutcome {
    /// All target paths were removed via SSH exec.
    Removed,
    /// The remote server refused shell exec or does not provide `rm`; caller should fall back to SFTP.
    ExecUnavailable,
}

const FAST_REMOVE_BATCH_BYTES: usize = 16 * 1024;
const FAST_REMOVE_TIMEOUT: Duration = Duration::from_secs(300);

fn validate_fast_remove_path(path: &str) -> Result<&str, SshError> {
    if !path.starts_with('/') || path.contains('\0') {
        return Err(SshError::Protocol(format!(
            "invalid remote path for fast remove: {path:?}"
        )));
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(SshError::Protocol(
            "refusing to delete the root directory".into(),
        ));
    }
    if path.split('/').any(|segment| segment == "..") {
        return Err(SshError::Protocol(format!(
            "refusing to delete path with parent traversal: {path:?}"
        )));
    }
    Ok(path)
}

fn build_fast_remove_commands(paths: &[String]) -> Result<Vec<String>, SshError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut commands = Vec::new();
    let mut current = String::from("rm -rf --");
    for path in paths {
        let valid = validate_fast_remove_path(path)?;
        let quoted = posix_single_quote(valid);
        if current.len() > "rm -rf --".len()
            && current.len() + 1 + quoted.len() > FAST_REMOVE_BATCH_BYTES
        {
            commands.push(current);
            current = String::from("rm -rf --");
        }
        current.push(' ');
        current.push_str(&quoted);
    }
    if current.len() > "rm -rf --".len() {
        commands.push(current);
    }
    Ok(commands)
}

fn is_exec_unavailable(code: Option<i32>, stderr: &str) -> bool {
    if matches!(code, Some(126 | 127)) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("command not found")
        || lower.contains("not allowed")
        || lower.contains("sftp only")
        || lower.contains("sftp-only")
        || lower.contains("subsystem")
}

/// Removes remote paths using `rm -rf --` over the shared SSH connection.
/// Returns [`FastRemoveOutcome::ExecUnavailable`] when shell exec is unavailable so callers can
/// seamlessly fall back to SFTP traversal.
pub async fn fast_remove(
    connection: &Arc<SshConnection>,
    paths: &[String],
) -> Result<FastRemoveOutcome, SshError> {
    let commands = build_fast_remove_commands(paths)?;
    for command in commands {
        let output = match connection
            .exec_controlled(
                &command,
                8192,
                CancellationToken::new(),
                Some(FAST_REMOVE_TIMEOUT),
            )
            .await
        {
            Ok(output) => output,
            Err(SshError::Channel(_)) => return Ok(FastRemoveOutcome::ExecUnavailable),
            Err(error) => return Err(error),
        };
        if output.code == Some(0) {
            continue;
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_exec_unavailable(output.code, &stderr) {
            return Ok(FastRemoveOutcome::ExecUnavailable);
        }
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            format!("rm failed with exit code {:?}", output.code)
        } else {
            detail.to_owned()
        };
        return Err(SshError::Protocol(message));
    }
    Ok(FastRemoveOutcome::Removed)
}

fn fs_error(error: SftpError, path: &str) -> FsError {
    match error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => FsError::NotFound(path.to_owned()),
            StatusCode::PermissionDenied => FsError::PermissionDenied(path.to_owned()),
            StatusCode::OpUnsupported => FsError::Unsupported(path.to_owned()),
            StatusCode::NoConnection | StatusCode::ConnectionLost => FsError::Closed,
            _ => FsError::Io(format!("{path}: {}", status.error_message)),
        },
        SftpError::Timeout => FsError::Io(format!("{path}: request timed out")),
        other => FsError::Io(format!("{path}: {other}")),
    }
}

fn metadata(attrs: &FileAttributes) -> Metadata {
    let file_type = attrs.file_type();
    let kind = if file_type.is_dir() {
        EntryKind::Dir
    } else if file_type.is_symlink() {
        EntryKind::Symlink
    } else if file_type.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    Metadata {
        kind,
        size: if kind == EntryKind::Dir {
            0
        } else {
            attrs.size.unwrap_or(0)
        },
        modified: attrs.mtime.map(i64::from),
        permissions: attrs.permissions.map(|mode| mode & 0o7777),
    }
}

#[async_trait]
impl FileSystem for SftpFs {
    fn label(&self) -> String {
        self.label.clone()
    }

    async fn home(&self) -> Result<String, FsError> {
        self.session
            .canonicalize(".")
            .await
            .map_err(|error| fs_error(error, "."))
    }

    async fn list(&self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let entries = self
            .session
            .read_dir(path)
            .await
            .map_err(|error| fs_error(error, path))?;
        Ok(entries
            .filter(|entry| {
                let name = entry.file_name();
                name != "." && name != ".."
            })
            .map(|entry| DirEntry {
                name: entry.file_name(),
                metadata: metadata(&entry.metadata()),
            })
            .collect())
    }

    async fn stat(&self, path: &str) -> Result<Metadata, FsError> {
        self.session
            .metadata(path)
            .await
            .map(|attrs| metadata(&attrs))
            .map_err(|error| fs_error(error, path))
    }

    async fn lstat(&self, path: &str) -> Result<Metadata, FsError> {
        self.session
            .symlink_metadata(path)
            .await
            .map(|attrs| metadata(&attrs))
            .map_err(|error| fs_error(error, path))
    }

    async fn set_permissions(&self, path: &str, mode: u32) -> Result<(), FsError> {
        let attrs = FileAttributes {
            permissions: Some(mode & 0o7777),
            ..FileAttributes::empty()
        };
        self.session
            .set_metadata(path, attrs)
            .await
            .map_err(|error| fs_error(error, path))
    }

    async fn mkdir(&self, path: &str) -> Result<(), FsError> {
        self.session
            .create_dir(path)
            .await
            .map_err(|error| fs_error(error, path))
    }

    async fn remove_file(&self, path: &str) -> Result<(), FsError> {
        self.session
            .remove_file(path)
            .await
            .map_err(|error| fs_error(error, path))
    }

    async fn remove_dir(&self, path: &str) -> Result<(), FsError> {
        self.session
            .remove_dir(path)
            .await
            .map_err(|error| fs_error(error, path))
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.session
            .rename(from, to)
            .await
            .map_err(|error| fs_error(error, from))
    }

    async fn open_read(&self, path: &str) -> Result<FsReader, FsError> {
        let file = self
            .session
            .open(path)
            .await
            .map_err(|error| fs_error(error, path))?;
        Ok(Box::new(file))
    }

    async fn open_write(&self, path: &str) -> Result<FsWriter, FsError> {
        let file = self
            .session
            .create(path)
            .await
            .map_err(|error| fs_error(error, path))?;
        Ok(Box::new(file))
    }

    async fn create_new_private(&self, path: &str) -> Result<FsWriter, FsError> {
        let attributes = FileAttributes {
            permissions: Some(0o600),
            ..FileAttributes::empty()
        };
        let file = self
            .session
            .open_with_flags_and_attributes(
                path,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                attributes.clone(),
            )
            .await
            .map_err(|error| fs_error(error, path))?;
        // Some servers ignore creation attributes. Require the private mode before returning a
        // writable stream, so no contents are written with broader permissions.
        if let Err(error) = self.session.set_metadata(path, attributes).await {
            drop(file);
            if let Err(cleanup) = self.session.remove_file(path).await {
                tracing::warn!(%cleanup, path, "removing a private SFTP file failed");
            }
            return Err(fs_error(error, path));
        }
        Ok(Box::new(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_remove_validates_and_quotes_paths() {
        for bad in ["", "/", "///", "relative/dir", "/tmp/../etc", "/tmp/a\0b"] {
            assert!(
                build_fast_remove_commands(&[bad.to_owned()]).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        let cmds = build_fast_remove_commands(&[
            "/tmp/my dir".into(),
            "/tmp/it's $HOME `id`".into(),
        ])
        .unwrap();
        assert_eq!(cmds.len(), 1);
        assert_eq!(
            cmds[0],
            "rm -rf -- '/tmp/my dir' '/tmp/it'\\''s $HOME `id`'"
        );
    }

    #[test]
    fn fast_remove_batches_large_path_lists() {
        let paths: Vec<String> = (0..300)
            .map(|i| format!("/tmp/very-long-directory-name-segment-{i:04}/subpath-item-{i:04}/leaf-node-data"))
            .collect();
        let cmds = build_fast_remove_commands(&paths).unwrap();
        assert!(cmds.len() >= 2);
        assert!(cmds.iter().all(|c| c.starts_with("rm -rf -- ")));
    }
}
