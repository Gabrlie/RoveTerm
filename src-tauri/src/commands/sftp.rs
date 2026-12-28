//! SFTP browsing and file transfer commands.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rove_fs::{
    Conflict, DirEntry, EntryKind, FileSystem, FsError, FsId, TextEditError, TextFile,
    TransferContext, TransferId, TransferPhase, TransferRequest, TransferState, TransferUpdate,
    extract_tar_gz_safe, install_extracted_dir, pack_dir_to_tar_gz, parse_sha256_marker,
    read_text_file, remove_all, save_text_file, sha256_file, validate_name,
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_rove_mobile::MobileBridgeExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::connect::{Source, with_connection};
use crate::error::CommandError;
use crate::mobile_files::{StagedUpload, absolute_local_path, mobile_error};
use crate::state::AppState;

/// Most paths accepted by one command.
const MAX_PATHS: usize = 1000;

/// Result of [`sftp_open`].
#[derive(Serialize)]
pub struct SftpOpened {
    /// File system session to pass to the other `sftp_*` commands.
    pub id: FsId,
    /// `user@host:port`.
    pub label: String,
    /// The login directory.
    pub home: String,
}

fn fs_id(id: &str) -> Result<FsId, CommandError> {
    Ok(id.parse()?)
}

/// Accepts an absolute POSIX path without NUL bytes.
fn remote_path(path: &str) -> Result<&str, CommandError> {
    if path.starts_with('/') && !path.contains('\0') {
        Ok(path)
    } else {
        Err(CommandError::new(
            "input.invalid",
            format!("not an absolute remote path: {path:?}"),
        ))
    }
}

/// Accepts an absolute local path.
fn local_path(path: &str) -> Result<&str, CommandError> {
    absolute_local_path(path)?;
    Ok(path)
}

fn check_count(paths: &[String]) -> Result<(), CommandError> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(CommandError::new(
            "input.invalid",
            format!("expected 1..={MAX_PATHS} paths, got {}", paths.len()),
        ));
    }
    Ok(())
}

/// Opens an SFTP session to a saved host (`host_id`) or a quick-connect `address`. Credentials
/// follow the same rules as opening a terminal.
#[tauri::command]
pub async fn sftp_open(
    state: State<'_, AppState>,
    host_id: Option<String>,
    address: Option<String>,
    password: Option<String>,
    password_kind: Option<String>,
    remember: bool,
) -> Result<SftpOpened, CommandError> {
    let source = Source::from_args(host_id, address, password, password_kind, remember)?;
    let sftp = with_connection(&state, &source, None, |connection| async move {
        connection.open_sftp().await
    })
    .await?;
    let home = sftp.home().await?;
    let label = sftp.label();
    let connection = Arc::clone(sftp.connection());
    let id = state.fs_sessions.insert(Arc::new(sftp));
    if let Ok(mut map) = state.fs_connections.lock() {
        map.insert(id, connection);
    }
    Ok(SftpOpened { id, label, home })
}

/// Lists a remote directory.
#[tauri::command]
pub async fn sftp_list(
    state: State<'_, AppState>,
    id: String,
    path: String,
) -> Result<Vec<DirEntry>, CommandError> {
    let fs = state.fs_sessions.get(fs_id(&id)?)?;
    Ok(fs.list(remote_path(&path)?).await?)
}

/// Reads a bounded UTF-8 text file and returns a version token for optimistic saves.
#[tauri::command]
pub async fn sftp_read_text(
    state: State<'_, AppState>,
    id: FsId,
    path: String,
) -> Result<TextFile, CommandError> {
    let fs = state.fs_sessions.get(id)?;
    read_text_file(fs.as_ref(), remote_path(&path)?)
        .await
        .map_err(text_edit_error)
}

/// Saves text only when the remote file still has the version that was read for editing.
#[tauri::command]
pub async fn sftp_save_text(
    state: State<'_, AppState>,
    id: FsId,
    path: String,
    version: String,
    text: String,
) -> Result<String, CommandError> {
    let fs = state.fs_sessions.get(id)?;
    save_text_file(fs.as_ref(), remote_path(&path)?, &version, &text)
        .await
        .map_err(text_edit_error)
}

fn text_edit_error(error: TextEditError) -> CommandError {
    CommandError::new(
        crate::external_edit::text_error_code(&error),
        error.to_string(),
    )
}

/// Creates the directory `name` inside `dir` and returns its path.
#[tauri::command]
pub async fn sftp_mkdir(
    state: State<'_, AppState>,
    id: String,
    dir: String,
    name: String,
) -> Result<String, CommandError> {
    let fs = state.fs_sessions.get(fs_id(&id)?)?;
    validate_name(&name)?;
    let path = fs.join(remote_path(&dir)?, &name);
    fs.mkdir(&path).await?;
    Ok(path)
}

/// Renames `path` to `name` within the same directory and returns the new path.
#[tauri::command]
pub async fn sftp_rename(
    state: State<'_, AppState>,
    id: String,
    path: String,
    name: String,
) -> Result<String, CommandError> {
    let fs = state.fs_sessions.get(fs_id(&id)?)?;
    validate_name(&name)?;
    let from = remote_path(&path)?;
    let parent = fs
        .parent(from)
        .ok_or_else(|| CommandError::new("input.invalid", "cannot rename the root directory"))?;
    let to = fs.join(&parent, &name);
    fs.rename(from, &to).await?;
    Ok(to)
}

/// Deletes files and directory trees. When `fast` is enabled and the session is backed by an SSH
/// connection, tries `rm -rf --` first and falls back to SFTP removal if shell exec is unavailable.
#[tauri::command]
pub async fn sftp_remove(
    state: State<'_, AppState>,
    id: String,
    paths: Vec<String>,
    fast: Option<bool>,
) -> Result<(), CommandError> {
    let fsid = fs_id(&id)?;
    let fs = state.fs_sessions.get(fsid)?;
    check_count(&paths)?;
    for path in &paths {
        let path = remote_path(path)?;
        if fs.parent(path).is_none() || path.split('/').any(|seg| seg == "..") {
            return Err(CommandError::new(
                "input.invalid",
                "refusing to delete the root directory or parent traversal path",
            ));
        }
    }
    if fast.unwrap_or(false) {
        let connection = state
            .fs_connections
            .lock()
            .ok()
            .and_then(|map| map.get(&fsid).cloned());
        if let Some(connection) = connection {
            match rove_ssh::fast_remove(&connection, &paths).await? {
                rove_ssh::FastRemoveOutcome::Removed => return Ok(()),
                rove_ssh::FastRemoveOutcome::ExecUnavailable => {
                    tracing::info!("SSH fast remove unavailable on remote server; falling back to SFTP");
                }
            }
        }
    }
    for path in &paths {
        remove_all(fs.as_ref(), path).await?;
    }
    Ok(())
}

/// Takes a separate handle to the same authenticated filesystem for an editor draft.
#[tauri::command]
pub fn sftp_retain(state: State<'_, AppState>, id: FsId) -> Result<FsId, CommandError> {
    let fs = state.fs_sessions.get(id)?;
    let retained = state.fs_sessions.insert(fs);
    if let Ok(mut map) = state.fs_connections.lock() {
        if let Some(connection) = map.get(&id).cloned() {
            map.insert(retained, connection);
        }
    }
    Ok(retained)
}

/// Releases this handle. Transfers and editor drafts keep their own references.
#[tauri::command]
pub fn sftp_close(state: State<'_, AppState>, id: String) -> Result<bool, CommandError> {
    let fsid = fs_id(&id)?;
    if let Ok(mut map) = state.fs_connections.lock() {
        map.remove(&fsid);
    }
    Ok(state.fs_sessions.remove(fsid))
}

fn enqueue_all(
    state: &AppState,
    src: &Arc<dyn FileSystem>,
    paths: &[String],
    dst: &Arc<dyn FileSystem>,
    dst_dir: &str,
    conflict: Conflict,
    tag: &str,
) -> Vec<TransferId> {
    paths
        .iter()
        .map(|path| {
            state.transfers.enqueue(TransferRequest {
                src: src.clone(),
                src_path: path.clone(),
                dst: dst.clone(),
                dst_dir: dst_dir.to_owned(),
                conflict,
                tag: tag.to_owned(),
            })
        })
        .collect()
}

/// Resolves upload names and stages files selected through the native picker.
#[tauri::command]
pub async fn transfer_prepare_upload(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<Vec<StagedUpload>, CommandError> {
    check_count(&paths)?;
    state.mobile_files.prepare_upload(&app, &paths).await
}

/// Releases prepared copies that were not queued for upload.
#[tauri::command]
pub fn transfer_discard_staged(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<(), CommandError> {
    if paths.len() > MAX_PATHS {
        return Err(CommandError::new("input.invalid", "too many staged paths"));
    }
    state.mobile_files.discard_staged(&paths);
    Ok(())
}

/// Opens a dedicated SFTP channel on the underlying SSH connection when available so large folder
/// transfers do not stall directory browsing on the main SFTP session.
async fn transfer_remote_fs(
    state: &AppState,
    fsid: FsId,
    fallback: Arc<dyn FileSystem>,
) -> Arc<dyn FileSystem> {
    let connection = state
        .fs_connections
        .lock()
        .ok()
        .and_then(|map| map.get(&fsid).cloned());
    if let Some(connection) = connection {
        match connection.open_sftp().await {
            Ok(dedicated) => return Arc::new(dedicated),
            Err(error) => {
                tracing::debug!(%error, "opening dedicated SFTP channel for transfer failed; reusing browser session");
            }
        }
    }
    fallback
}

fn path_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

fn ssh_to_fs_error(error: rove_ssh::SshError, path: &str) -> FsError {
    match error {
        rove_ssh::SshError::Channel(msg) if msg.contains("cancelled") => FsError::Cancelled,
        other => FsError::Io(format!("{path}: {other}")),
    }
}

async fn verify_pair_sha256(
    ctx: &TransferContext,
    connection: &Arc<rove_ssh::SshConnection>,
    local_file: &str,
    remote_file: &str,
) -> Result<(), FsError> {
    ctx.set_phase(TransferPhase::Verifying);
    let local_path = PathBuf::from(local_file);
    let cancel = ctx.cancel_token().clone();
    let local_hash = tokio::task::spawn_blocking(move || sha256_file(&local_path, &cancel))
        .await
        .map_err(|e| FsError::Io(e.to_string()))??;
    let remote_hash = rove_ssh::remote_sha256(connection, remote_file, ctx.cancel_token().clone())
        .await
        .map_err(|e| ssh_to_fs_error(e, remote_file))?
        .ok_or_else(|| {
            FsError::Io(format!(
                "{remote_file}: remote SHA-256 verification tool (sha256sum/shasum) is unavailable"
            ))
        })?;
    if local_hash != remote_hash {
        return Err(FsError::Io(format!(
            "{remote_file}: SHA-256 mismatch (expected {remote_hash}, got {local_hash})"
        )));
    }
    Ok(())
}

async fn run_archive_or_verified_download(
    ctx: TransferContext,
    req: TransferRequest,
    connection: Arc<rove_ssh::SshConnection>,
    compressed_folder: bool,
    verify_hash: bool,
) -> Result<(), FsError> {
    let top = tokio::select! {
        () = ctx.cancel_token().cancelled() => return Err(FsError::Cancelled),
        res = req.src.stat(&req.src_path) => res?,
    };
    if top.kind == EntryKind::Dir && compressed_folder {
        let Some((dst_path, reservation)) = ctx.resolve_destination(&req, EntryKind::Dir).await?
        else {
            ctx.set_skipped();
            return Ok(());
        };
        ctx.set_dst_path(dst_path.clone());
        let Some(src_parent) = req.src.parent(&req.src_path) else {
            drop(reservation);
            return ctx.run_standard(&req).await;
        };
        let src_name = path_basename(&req.src_path);
        let cmd = rove_ssh::build_tar_download_command(&src_parent, &src_name, verify_hash)
            .map_err(|e| ssh_to_fs_error(e, &req.src_path))?;
        let mut stream = match connection
            .exec_stream(&cmd, ctx.cancel_token().clone())
            .await
        {
            Ok(stream) => stream,
            Err(rove_ssh::SshError::Channel(_)) => {
                tracing::info!("SSH exec unavailable for compressed folder download; falling back to SFTP");
                drop(reservation);
                return ctx.run_standard(&req).await;
            }
            Err(error) => return Err(ssh_to_fs_error(error, &req.src_path)),
        };

        let dst_parent = Path::new(&dst_path)
            .parent()
            .ok_or_else(|| FsError::InvalidPath(dst_path.clone()))?
            .to_path_buf();
        let dst_name = path_basename(&dst_path);
        let temp_archive = dst_parent.join(format!(".{dst_name}.{}.tar.gz.part", ctx.id()));
        let staging_dir = dst_parent.join(format!(".{dst_name}.{}.extract", ctx.id()));

        ctx.set_phase(TransferPhase::Transferring);
        let mut out = tokio::fs::File::create(&temp_archive)
            .await
            .map_err(|e| FsError::from_io(&e, &temp_archive.to_string_lossy()))?;
        let mut downloaded_bytes = 0u64;
        let stream_write_res: Result<(), FsError> = async {
            while let Some(chunk) = tokio::select! {
                () = ctx.cancel_token().cancelled() => return Err(FsError::Cancelled),
                next = stream.stdout.recv() => next,
            } {
                out.write_all(&chunk)
                    .await
                    .map_err(|e| FsError::from_io(&e, &temp_archive.to_string_lossy()))?;
                let len = chunk.len() as u64;
                downloaded_bytes += len;
                ctx.add_bytes_done(len);
            }
            out.flush()
                .await
                .map_err(|e| FsError::from_io(&e, &temp_archive.to_string_lossy()))?;
            Ok(())
        }
        .await;
        drop(out);

        if let Err(error) = stream_write_res {
            let _ = tokio::fs::remove_file(&temp_archive).await;
            return Err(error);
        }

        let exit = stream
            .wait
            .await
            .map_err(|e| FsError::Io(e.to_string()))?
            .map_err(|e| ssh_to_fs_error(e, &req.src_path))?;
        let stderr = String::from_utf8_lossy(&exit.stderr).to_string();
        if matches!(exit.code, Some(126 | 127)) && downloaded_bytes == 0 {
            let _ = tokio::fs::remove_file(&temp_archive).await;
            tracing::info!("remote tar unavailable for compressed download; falling back to SFTP");
            drop(reservation);
            return ctx.run_standard(&req).await;
        }
        if exit.code != Some(0) {
            let _ = tokio::fs::remove_file(&temp_archive).await;
            let detail = stderr.trim();
            return Err(FsError::Io(if detail.is_empty() {
                format!("{}: remote tar failed with exit code {:?}", req.src_path, exit.code)
            } else {
                format!("{}: {detail}", req.src_path)
            }));
        }

        if verify_hash {
            ctx.set_phase(TransferPhase::Verifying);
            let Some(remote_hash) = parse_sha256_marker(&stderr, "ROVE_SHA256:") else {
                let _ = tokio::fs::remove_file(&temp_archive).await;
                return Err(FsError::Io(format!(
                    "{}: remote SHA-256 verification tool (sha256sum/shasum) is unavailable",
                    req.src_path
                )));
            };
            let archive_clone = temp_archive.clone();
            let cancel = ctx.cancel_token().clone();
            let local_hash = tokio::task::spawn_blocking(move || sha256_file(&archive_clone, &cancel))
                .await
                .map_err(|e| FsError::Io(e.to_string()))??;
            if local_hash != remote_hash {
                let _ = tokio::fs::remove_file(&temp_archive).await;
                return Err(FsError::Io(format!(
                    "{}: archive SHA-256 mismatch (expected {remote_hash}, got {local_hash})",
                    req.src_path
                )));
            }
        }

        ctx.set_phase(TransferPhase::Extracting);
        let archive_clone = temp_archive.clone();
        let stage_clone = staging_dir.clone();
        let cancel = ctx.cancel_token().clone();
        let extracted = tokio::task::spawn_blocking(move || {
            extract_tar_gz_safe(&archive_clone, &stage_clone, &cancel)
        })
        .await
        .map_err(|e| FsError::Io(e.to_string()))?;
        let _ = tokio::fs::remove_file(&temp_archive).await;
        let (files_extracted, unpacked_bytes) = match extracted {
            Ok(stats) => stats,
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&staging_dir).await;
                return Err(error);
            }
        };

        let extracted_root = {
            let nested = staging_dir.join(&src_name);
            if nested.is_dir() {
                nested
            } else {
                staging_dir.clone()
            }
        };
        let dst_final = PathBuf::from(&dst_path);
        let conflict = req.conflict;
        let cancel = ctx.cancel_token().clone();
        let install_res = tokio::task::spawn_blocking(move || {
            install_extracted_dir(&extracted_root, &dst_final, conflict, &cancel)
        })
        .await
        .map_err(|e| FsError::Io(e.to_string()))?;
        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        install_res?;

        let total_bytes = unpacked_bytes.max(downloaded_bytes);
        ctx.set_counts_done(files_extracted, total_bytes, files_extracted, total_bytes);
        return Ok(());
    }

    ctx.run_standard(&req).await?;
    if top.kind == EntryKind::File && verify_hash && !ctx.is_skipped() {
        let local_dst = ctx.dst_path();
        if let Err(error) = verify_pair_sha256(&ctx, &connection, &local_dst, &req.src_path).await {
            let _ = tokio::fs::remove_file(&local_dst).await;
            return Err(error);
        }
    }
    Ok(())
}

async fn run_archive_or_verified_upload(
    ctx: TransferContext,
    req: TransferRequest,
    connection: Arc<rove_ssh::SshConnection>,
    compressed_folder: bool,
    verify_hash: bool,
) -> Result<(), FsError> {
    let top = tokio::select! {
        () = ctx.cancel_token().cancelled() => return Err(FsError::Cancelled),
        res = req.src.stat(&req.src_path) => res?,
    };
    if top.kind == EntryKind::Dir && compressed_folder {
        let Some((dst_path, reservation)) = ctx.resolve_destination(&req, EntryKind::Dir).await?
        else {
            ctx.set_skipped();
            return Ok(());
        };
        ctx.set_dst_path(dst_path.clone());
        let Some(dst_parent) = req.dst.parent(&dst_path) else {
            drop(reservation);
            return ctx.run_standard(&req).await;
        };
        let dst_name = path_basename(&dst_path);
        let temp_archive = std::env::temp_dir().join(format!("roveterm-upload-{}.tar.gz", ctx.id()));

        let src_dir = PathBuf::from(&req.src_path);
        let archive_clone = temp_archive.clone();
        let root_name = dst_name.clone();
        let cancel = ctx.cancel_token().clone();
        let packed = tokio::task::spawn_blocking(move || {
            pack_dir_to_tar_gz(&src_dir, &root_name, &archive_clone, &cancel)
        })
        .await
        .map_err(|e| FsError::Io(e.to_string()))?;
        let (files_packed, archive_bytes, local_sha256) = match packed {
            Ok(info) => info,
            Err(error) => {
                let _ = tokio::fs::remove_file(&temp_archive).await;
                return Err(error);
            }
        };

        ctx.set_totals(files_packed, archive_bytes);
        ctx.set_phase(TransferPhase::Transferring);
        let cmd = rove_ssh::build_tar_upload_command(
            &dst_parent,
            verify_hash.then_some(local_sha256.as_str()),
        )
        .map_err(|e| ssh_to_fs_error(e, &dst_path))?;

        let stream = match connection
            .exec_stream(&cmd, ctx.cancel_token().clone())
            .await
        {
            Ok(stream) => stream,
            Err(rove_ssh::SshError::Channel(_)) => {
                let _ = tokio::fs::remove_file(&temp_archive).await;
                tracing::info!("SSH exec unavailable for compressed folder upload; falling back to SFTP");
                drop(reservation);
                return ctx.run_standard(&req).await;
            }
            Err(error) => {
                let _ = tokio::fs::remove_file(&temp_archive).await;
                return Err(ssh_to_fs_error(error, &dst_path));
            }
        };

        let send_res: Result<(), FsError> = async {
            let mut input = tokio::fs::File::open(&temp_archive)
                .await
                .map_err(|e| FsError::from_io(&e, &temp_archive.to_string_lossy()))?;
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = tokio::select! {
                    () = ctx.cancel_token().cancelled() => return Err(FsError::Cancelled),
                    res = input.read(&mut buf) => res.map_err(|e| FsError::from_io(&e, &temp_archive.to_string_lossy()))?,
                };
                if n == 0 {
                    break;
                }
                tokio::select! {
                    () = ctx.cancel_token().cancelled() => return Err(FsError::Cancelled),
                    res = stream.stdin.write_all(&buf[..n]) => res.map_err(|e| ssh_to_fs_error(e, &dst_path))?,
                }
                ctx.add_bytes_done(n as u64);
            }
            stream
                .stdin
                .eof()
                .await
                .map_err(|e| ssh_to_fs_error(e, &dst_path))?;
            Ok(())
        }
        .await;
        let _ = tokio::fs::remove_file(&temp_archive).await;
        send_res?;

        if verify_hash {
            ctx.set_phase(TransferPhase::Verifying);
        } else {
            ctx.set_phase(TransferPhase::Extracting);
        }
        let exit = stream
            .wait
            .await
            .map_err(|e| FsError::Io(e.to_string()))?
            .map_err(|e| ssh_to_fs_error(e, &dst_path))?;
        let stderr = String::from_utf8_lossy(&exit.stderr).to_string();
        if matches!(exit.code, Some(126 | 127)) {
            tracing::info!("remote tar unavailable for compressed upload; falling back to SFTP");
            drop(reservation);
            return ctx.run_standard(&req).await;
        }
        if exit.code == Some(21) || stderr.contains("ROVE_HASH_UNAVAILABLE") {
            return Err(FsError::Io(format!(
                "{dst_path}: remote SHA-256 verification tool (sha256sum/shasum) is unavailable"
            )));
        }
        if exit.code == Some(22) || stderr.contains("ROVE_HASH_MISMATCH") {
            return Err(FsError::Io(format!(
                "{dst_path}: remote archive SHA-256 mismatch; archive was not extracted"
            )));
        }
        if exit.code != Some(0) {
            let detail = stderr.trim();
            return Err(FsError::Io(if detail.is_empty() {
                format!("{dst_path}: remote tar extract failed with exit code {:?}", exit.code)
            } else {
                format!("{dst_path}: {detail}")
            }));
        }
        ctx.set_counts_done(files_packed, archive_bytes, files_packed, archive_bytes);
        return Ok(());
    }

    ctx.run_standard(&req).await?;
    if top.kind == EntryKind::File && verify_hash && !ctx.is_skipped() {
        let remote_dst = ctx.dst_path();
        verify_pair_sha256(&ctx, &connection, &req.src_path, &remote_dst).await?;
    }
    Ok(())
}

/// Queues uploads of local files or directories into `remote_dir`.
#[tauri::command]
pub async fn transfer_upload(
    state: State<'_, AppState>,
    id: String,
    local_paths: Vec<String>,
    remote_dir: String,
    conflict: Conflict,
) -> Result<Vec<TransferId>, CommandError> {
    let fsid = fs_id(&id)?;
    let remote = state.fs_sessions.get(fsid)?;
    check_count(&local_paths)?;
    for path in &local_paths {
        local_path(path)?;
    }
    let remote_dir_valid = remote_path(&remote_dir)?.to_owned();
    let file_prefs = state
        .vault
        .preferences()
        .map(|prefs| prefs.files)
        .unwrap_or_default();
    let connection = state
        .fs_connections
        .lock()
        .ok()
        .and_then(|map| map.get(&fsid).cloned());
    let remote = transfer_remote_fs(&state, fsid, remote).await;
    let local: Arc<dyn FileSystem> = state.local_fs.clone();
    let ids = if let Some(connection) = connection
        .filter(|_| file_prefs.compressed_folder_transfer || file_prefs.verify_transfer_hash)
    {
        local_paths
            .iter()
            .map(|path| {
                let connection = Arc::clone(&connection);
                let compressed = file_prefs.compressed_folder_transfer;
                let verify = file_prefs.verify_transfer_hash;
                state.transfers.enqueue_custom(
                    TransferRequest {
                        src: local.clone(),
                        src_path: path.clone(),
                        dst: remote.clone(),
                        dst_dir: remote_dir_valid.clone(),
                        conflict,
                        tag: "upload".to_owned(),
                    },
                    move |ctx, req| {
                        run_archive_or_verified_upload(ctx, req, connection, compressed, verify)
                    },
                )
            })
            .collect()
    } else {
        enqueue_all(
            &state,
            &local,
            &local_paths,
            &remote,
            &remote_dir_valid,
            conflict,
            "upload",
        )
    };
    for (path, id) in local_paths.iter().zip(ids.iter().copied()) {
        state.mobile_files.bind_transfer(path, id);
    }
    // A fast transfer may finish and be cleared before its staging directory is bound.
    let mut finished: HashSet<_> = ids.iter().copied().collect();
    for row in state.transfers.list() {
        if !row.state.is_final() {
            finished.remove(&row.id);
        }
    }
    for id in finished {
        state.mobile_files.finish_transfer(id);
    }
    Ok(ids)
}

/// Queues downloads of remote files or directories into `local_dir`, or into the system download
/// directory when absent.
#[tauri::command]
pub async fn transfer_download(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    remote_paths: Vec<String>,
    local_dir: Option<String>,
    conflict: Conflict,
) -> Result<Vec<TransferId>, CommandError> {
    let fsid = fs_id(&id)?;
    let remote = state.fs_sessions.get(fsid)?;
    check_count(&remote_paths)?;
    for path in &remote_paths {
        remote_path(path)?;
    }
    let local_dir = match local_dir {
        Some(dir) => local_path(&dir)?.to_owned(),
        None => download_dir(&app)?,
    };
    let file_prefs = state
        .vault
        .preferences()
        .map(|prefs| prefs.files)
        .unwrap_or_default();
    let connection = state
        .fs_connections
        .lock()
        .ok()
        .and_then(|map| map.get(&fsid).cloned());
    let remote = transfer_remote_fs(&state, fsid, remote).await;
    let local: Arc<dyn FileSystem> = state.local_fs.clone();
    if let Some(connection) = connection
        .filter(|_| file_prefs.compressed_folder_transfer || file_prefs.verify_transfer_hash)
    {
        return Ok(remote_paths
            .iter()
            .map(|path| {
                let connection = Arc::clone(&connection);
                let compressed = file_prefs.compressed_folder_transfer;
                let verify = file_prefs.verify_transfer_hash;
                state.transfers.enqueue_custom(
                    TransferRequest {
                        src: remote.clone(),
                        src_path: path.clone(),
                        dst: local.clone(),
                        dst_dir: local_dir.clone(),
                        conflict,
                        tag: "download".to_owned(),
                    },
                    move |ctx, req| {
                        run_archive_or_verified_download(ctx, req, connection, compressed, verify)
                    },
                )
            })
            .collect());
    }
    Ok(enqueue_all(
        &state,
        &remote,
        &remote_paths,
        &local,
        &local_dir,
        conflict,
        "download",
    ))
}

/// Returns which of `names` already exist in `local_dir` (or the system download directory), so
/// the user can choose how to resolve the clash before downloading.
#[tauri::command]
pub async fn transfer_local_clashes(
    app: AppHandle,
    state: State<'_, AppState>,
    names: Vec<String>,
    local_dir: Option<String>,
) -> Result<Vec<String>, CommandError> {
    check_count(&names)?;
    let dir = match local_dir {
        Some(dir) => local_path(&dir)?.to_owned(),
        None => download_dir(&app)?,
    };
    let mut clashes = Vec::new();
    for name in names {
        rove_fs::validate_name(&name)?;
        let path = state.local_fs.join(&dir, &name);
        match state.local_fs.stat(&path).await {
            Ok(_) => clashes.push(name),
            Err(rove_fs::FsError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(clashes)
}

/// The platform download directory; falls back to an existing `~/Downloads` where the platform
/// reports none (Linux without `user-dirs.dirs`).
#[cfg(desktop)]
fn download_dir(app: &AppHandle) -> Result<String, CommandError> {
    let paths = app.path();
    let dir = match paths.download_dir() {
        Ok(dir) => dir,
        Err(error) => paths
            .home_dir()
            .map(|home| home.join("Downloads"))
            .ok()
            .filter(|dir| dir.is_dir())
            .ok_or_else(|| CommandError::new("fs.no_download_dir", error.to_string()))?,
    };
    Ok(dir.to_string_lossy().into_owned())
}

#[cfg(mobile)]
fn download_dir(app: &AppHandle) -> Result<String, CommandError> {
    let paths = app.path();
    let dir = paths
        .download_dir()
        .ok()
        .filter(|dir| std::fs::create_dir_all(dir).is_ok())
        .or_else(|| {
            app_download_dir(app)
                .ok()
                .filter(|dir| std::fs::create_dir_all(dir).is_ok())
        })
        .ok_or_else(|| {
            CommandError::new("fs.no_download_dir", "download directory is unavailable")
        })?;
    Ok(dir.to_string_lossy().into_owned())
}

#[cfg(mobile)]
fn app_download_dir(app: &AppHandle) -> tauri::Result<PathBuf> {
    Ok(app.path().app_data_dir()?.join("downloads"))
}

#[cfg(target_os = "android")]
fn stage_fallback_download(
    app: &AppHandle,
    mobile_files: &crate::mobile_files::MobileFiles,
    path: &Path,
) -> Result<Option<crate::mobile_files::StagedTempFile>, CommandError> {
    let Ok(dir) = app_download_dir(app) else {
        return Ok(None);
    };
    path.starts_with(&dir)
        .then(|| mobile_files.stage_share_source(path, &dir))
        .transpose()
}

/// Lists known transfers, oldest first.
#[tauri::command]
pub fn transfer_list(state: State<'_, AppState>) -> Vec<TransferUpdate> {
    state.transfers.list()
}

/// Cancels a transfer. Returns `false` when it is unknown or already finished.
#[tauri::command]
pub fn transfer_cancel(state: State<'_, AppState>, id: String) -> Result<bool, CommandError> {
    let id: TransferId = id
        .parse()
        .map_err(|error: FsError| CommandError::from(error))?;
    Ok(state.transfers.cancel(id))
}

fn finished_download(rows: Vec<TransferUpdate>, id: &str) -> Result<TransferUpdate, CommandError> {
    let id: TransferId = id.parse()?;
    rows.into_iter()
        .find(|row| {
            row.id == id
                && row.tag == "download"
                && row.state == TransferState::Done
                && !row.skipped
        })
        .ok_or_else(|| CommandError::new("fs.not_found", "no finished download with that id"))
}

/// Reveals a finished download on desktop or opens the native share sheet on mobile.
#[tauri::command(async)]
pub fn transfer_reveal(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), CommandError> {
    let row = finished_download(state.transfers.list(), &id)?;
    let path = PathBuf::from(&row.dst_path);
    if !path.exists() {
        return Err(CommandError::new(
            "fs.not_found",
            "the downloaded file is gone",
        ));
    }
    #[cfg(target_os = "android")]
    let staged = stage_fallback_download(&app, &state.mobile_files, &path)?;
    #[cfg(target_os = "android")]
    let path = staged.as_ref().map_or(path.as_path(), |file| file.path());
    #[cfg(not(target_os = "android"))]
    let path = path.as_path();
    crate::reveal::share_or_reveal(&app, path, Some(&row.name))
        .map_err(|error| CommandError::new("app.io", error))?;
    #[cfg(target_os = "android")]
    if let Some(staged) = staged {
        staged.keep_until_sweep();
    }
    Ok(())
}

/// Exports a finished file download. Returns false when the picker is cancelled.
#[tauri::command]
pub async fn transfer_export(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<bool, CommandError> {
    let row = finished_download(state.transfers.list(), &id)?;
    #[cfg(target_os = "android")]
    let mobile_files = state.mobile_files.clone();
    tauri::async_runtime::spawn_blocking(move || {
        check_export_file(Path::new(&row.dst_path))?;
        #[cfg(target_os = "android")]
        let staged = stage_fallback_download(&app, &mobile_files, Path::new(&row.dst_path))?;
        #[cfg(target_os = "android")]
        let path = match &staged {
            Some(file) => file
                .path()
                .to_str()
                .ok_or_else(|| CommandError::new("input.invalid", "file path must be UTF-8"))?,
            None => &row.dst_path,
        };
        #[cfg(not(target_os = "android"))]
        let path = &row.dst_path;
        app.rove_mobile()
            .export_file(path, &row.name)
            .map_err(|error| mobile_error(error, "app.io"))
    })
    .await
    .map_err(|error| CommandError::new("app.task", error.to_string()))?
}

fn check_export_file(path: &Path) -> Result<(), CommandError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            "fs.not_found"
        } else {
            "app.io"
        };
        CommandError::new(code, error.to_string())
    })?;
    if !metadata.is_file() {
        return Err(CommandError::new("input.invalid", "export requires a file"));
    }
    Ok(())
}

/// Forgets finished transfers.
#[tauri::command]
pub fn transfer_clear(state: State<'_, AppState>) {
    state.transfers.clear_finished();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_validation() {
        assert!(remote_path("/srv/www").is_ok());
        assert!(remote_path("relative").is_err());
        assert!(remote_path("/a\0b").is_err());
        assert!(check_count(&[]).is_err());
        assert!(check_count(&["/a".into()]).is_ok());
    }

    #[test]
    fn export_requires_an_existing_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("download.txt");
        assert_eq!(check_export_file(&file).unwrap_err().code, "fs.not_found");
        assert_eq!(
            check_export_file(dir.path()).unwrap_err().code,
            "input.invalid"
        );
        std::fs::write(&file, b"download").unwrap();
        assert!(check_export_file(&file).is_ok());
    }
}
