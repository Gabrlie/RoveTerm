//! SFTP as a [`FileSystem`], on a channel of a shared [`SshConnection`](crate::SshConnection).

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use rove_fs::{DirEntry, EntryKind, FileSystem, FsError, FsReader, FsWriter, Metadata};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::connection::{ChannelLease, SshConnection};
use crate::shell_options::posix_single_quote;
use crate::SshError;

/// An SFTP session backed directly by [`RawSftpSession`], avoiding `russh-sftp`'s directory handle
/// leaks and small-file concurrent EOF read storms. Keeps its connection open until dropped.
pub struct SftpFs {
    raw: Arc<RawSftpSession>,
    read_chunk: u32,
    write_chunk: u32,
    label: String,
    lease: ChannelLease,
}

impl SftpFs {
    pub(crate) fn new(
        raw: Arc<RawSftpSession>,
        read_chunk: u32,
        write_chunk: u32,
        label: String,
        lease: ChannelLease,
    ) -> Self {
        Self {
            raw,
            read_chunk,
            write_chunk,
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

fn io_error(error: SftpError) -> io::Error {
    match error {
        SftpError::Status(status) => {
            let kind = match status.status_code {
                StatusCode::NoSuchFile => io::ErrorKind::NotFound,
                StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied,
                StatusCode::NoConnection | StatusCode::ConnectionLost => {
                    io::ErrorKind::BrokenPipe
                }
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, status.error_message)
        }
        SftpError::Timeout => io::Error::new(io::ErrorKind::TimedOut, "sftp request timed out"),
        other => io::Error::other(other.to_string()),
    }
}

fn is_eof(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == StatusCode::Eof)
}

/// Bounded streaming reader over a raw SFTP file handle.
/// Reads small files in a single request without past-EOF bursts and pipelines up to 4 chunks for
/// larger files while always awaiting `CLOSE` when finished or dropped.
struct SftpReader {
    rx: mpsc::Receiver<io::Result<Bytes>>,
    buf: Bytes,
    done: bool,
}

impl SftpReader {
    fn spawn(
        raw: Arc<RawSftpSession>,
        handle: String,
        chunk_len: u32,
        known_size: Option<u64>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(4);
        tokio::spawn(async move {
            Self::pump(raw, handle, chunk_len.max(16 * 1024), known_size, tx).await;
        });
        Self {
            rx,
            buf: Bytes::new(),
            done: false,
        }
    }

    async fn pump(
        raw: Arc<RawSftpSession>,
        handle: String,
        chunk_len: u32,
        known_size: Option<u64>,
        tx: mpsc::Sender<io::Result<Bytes>>,
    ) {
        let result = Self::pump_body(&raw, &handle, chunk_len, known_size, &tx).await;
        let _ = raw.close(&handle).await;
        if let Err(error) = result {
            let _ = tx.send(Err(error)).await;
        }
    }

    async fn pump_body(
        raw: &Arc<RawSftpSession>,
        handle: &str,
        chunk_len: u32,
        known_size: Option<u64>,
        tx: &mpsc::Sender<io::Result<Bytes>>,
    ) -> io::Result<()> {
        if known_size == Some(0) {
            return Ok(());
        }
        let mut offset: u64 = 0;

        // First probe read discovers the server's actual read chunk limit (e.g. OpenSSH caps at 32 KiB)
        // and finishes small files in a single round-trip with zero past-EOF probes.
        let first_len = known_size
            .map(|size| size.min(u64::from(chunk_len)) as u32)
            .unwrap_or(chunk_len);
        let first = match raw.read(handle, 0, first_len).await {
            Ok(packet) => packet.data,
            Err(error) if is_eof(&error) => return Ok(()),
            Err(error) => return Err(io_error(error)),
        };
        if first.is_empty() {
            return Ok(());
        }
        let first_got = first.len() as u64;
        offset += first_got;
        if tx.send(Ok(Bytes::from(first))).await.is_err() {
            return Ok(());
        }
        if known_size.is_some_and(|size| offset >= size) {
            return Ok(());
        }

        // For known-size larger files, pipeline up to 4 aligned reads at the server's observed chunk size.
        if let Some(total) = known_size {
            let stride = (first_got as u32).clamp(16 * 1024, chunk_len);
            const PIPELINE: usize = 4;
            let mut in_flight = std::collections::VecDeque::with_capacity(PIPELINE);
            let mut next_offset = offset;

            while next_offset < total || !in_flight.is_empty() {
                while in_flight.len() < PIPELINE && next_offset < total {
                    let req_len = (total - next_offset).min(u64::from(stride)) as u32;
                    let raw = Arc::clone(raw);
                    let handle = handle.to_owned();
                    let req_off = next_offset;
                    in_flight.push_back((
                        req_off,
                        req_len,
                        tokio::spawn(async move { raw.read(handle, req_off, req_len).await }),
                    ));
                    next_offset += u64::from(req_len);
                }

                let Some((req_off, req_len, task)) = in_flight.pop_front() else {
                    break;
                };
                let data = match task.await {
                    Ok(Ok(packet)) => packet.data,
                    Ok(Err(error)) if is_eof(&error) => return Ok(()),
                    Ok(Err(error)) => return Err(io_error(error)),
                    Err(error) => return Err(io::Error::other(error.to_string())),
                };
                if data.is_empty() {
                    return Ok(());
                }
                let got = data.len() as u64;
                if tx.send(Ok(Bytes::from(data))).await.is_err() {
                    return Ok(());
                }
                if got < u64::from(req_len) {
                    // Server returned a short read (smaller than requested or truncated file).
                    // Discard speculative in-flight reads past this offset and continue sequentially.
                    for (_, _, pending) in in_flight.drain(..) {
                        pending.abort();
                    }
                    offset = req_off + got;
                    break;
                }
                offset = req_off + got;
            }
            if offset >= total {
                return Ok(());
            }
        }

        // Sequential fallback for unknown-size files or after a short read.
        loop {
            let req_len = known_size
                .map(|size| size.saturating_sub(offset).min(u64::from(chunk_len)) as u32)
                .unwrap_or(chunk_len);
            if req_len == 0 {
                return Ok(());
            }
            let data = match raw.read(handle, offset, req_len).await {
                Ok(packet) => packet.data,
                Err(error) if is_eof(&error) => return Ok(()),
                Err(error) => return Err(io_error(error)),
            };
            if data.is_empty() {
                return Ok(());
            }
            offset += data.len() as u64;
            if tx.send(Ok(Bytes::from(data))).await.is_err() {
                return Ok(());
            }
            if known_size.is_some_and(|size| offset >= size) {
                return Ok(());
            }
        }
    }
}

impl AsyncRead for SftpReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.done {
            return Poll::Ready(Ok(()));
        }
        while self.buf.is_empty() {
            match self.rx.poll_recv(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    self.done = true;
                    return Poll::Ready(Ok(()));
                }
                Poll::Ready(Some(Err(error))) => {
                    self.done = true;
                    return Poll::Ready(Err(error));
                }
                Poll::Ready(Some(Ok(chunk))) => {
                    self.buf = chunk;
                }
            }
        }
        let take = self.buf.len().min(buf.remaining());
        let head = self.buf.split_to(take);
        buf.put_slice(&head);
        Poll::Ready(Ok(()))
    }
}

/// Chunked writer over a raw SFTP file handle that cleanly flushes and awaits `CLOSE` on shutdown.
struct SftpWriter {
    raw: Arc<RawSftpSession>,
    handle: Option<String>,
    offset: u64,
    chunk_len: usize,
    pending: Vec<u8>,
    writing: Option<Pin<Box<dyn std::future::Future<Output = io::Result<()>> + Send>>>,
    closing: Option<Pin<Box<dyn std::future::Future<Output = io::Result<()>> + Send>>>,
    closed: bool,
}

impl SftpWriter {
    fn new(raw: Arc<RawSftpSession>, handle: String, chunk_len: u32) -> Self {
        let chunk_len = (chunk_len as usize).clamp(16 * 1024, 256 * 1024);
        Self {
            raw,
            handle: Some(handle),
            offset: 0,
            chunk_len,
            pending: Vec::with_capacity(chunk_len),
            writing: None,
            closing: None,
            closed: false,
        }
    }

    fn poll_in_flight(&mut self, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        if let Some(fut) = self.writing.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => {
                    self.writing = None;
                    return Poll::Ready(result);
                }
            }
        }
        Poll::Ready(Ok(()))
    }

    fn start_flush_chunk(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let Some(handle) = self.handle.clone() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "sftp writer closed"));
        };
        let take = self.pending.len().min(self.chunk_len);
        let data: Vec<u8> = self.pending.drain(..take).collect();
        let offset = self.offset;
        self.offset += data.len() as u64;
        let raw = Arc::clone(&self.raw);
        self.writing = Some(Box::pin(async move {
            raw.write(handle, offset, data).await.map(|_| ()).map_err(io_error)
        }));
        Ok(())
    }
}

impl Drop for SftpWriter {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let raw = Arc::clone(&self.raw);
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    let _ = raw.close(handle).await;
                });
            }
        }
    }
}

impl AsyncWrite for SftpWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "sftp writer already closed",
            )));
        }
        if let Poll::Pending = self.poll_in_flight(cx)? {
            return Poll::Pending;
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let space = self.chunk_len.saturating_sub(self.pending.len());
        if space == 0 {
            self.start_flush_chunk()?;
            return match self.poll_in_flight(cx)? {
                Poll::Pending => Poll::Pending,
                Poll::Ready(()) => {
                    let take = buf.len().min(self.chunk_len);
                    self.pending.extend_from_slice(&buf[..take]);
                    if self.pending.len() >= self.chunk_len {
                        self.start_flush_chunk()?;
                        let _ = self.poll_in_flight(cx)?;
                    }
                    Poll::Ready(Ok(take))
                }
            };
        }
        let take = buf.len().min(space);
        self.pending.extend_from_slice(&buf[..take]);
        if self.pending.len() >= self.chunk_len {
            self.start_flush_chunk()?;
            let _ = self.poll_in_flight(cx)?;
        }
        Poll::Ready(Ok(take))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        loop {
            match self.poll_in_flight(cx)? {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => {}
            }
            if self.pending.is_empty() {
                return Poll::Ready(Ok(()));
            }
            self.start_flush_chunk()?;
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        if self.closed {
            return Poll::Ready(Ok(()));
        }
        match self.as_mut().poll_flush(cx)? {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(()) => {}
        }
        if self.closing.is_none() {
            if let Some(handle) = self.handle.take() {
                let raw = Arc::clone(&self.raw);
                self.closing = Some(Box::pin(async move {
                    raw.close(handle).await.map(|_| ()).map_err(io_error)
                }));
            } else {
                self.closed = true;
                return Poll::Ready(Ok(()));
            }
        }
        if let Some(fut) = self.closing.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => {
                    self.closing = None;
                    self.closed = true;
                    return Poll::Ready(result);
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

#[async_trait]
impl FileSystem for SftpFs {
    fn label(&self) -> String {
        self.label.clone()
    }

    async fn home(&self) -> Result<String, FsError> {
        let name = self
            .raw
            .realpath(".")
            .await
            .map_err(|error| fs_error(error, "."))?;
        name.files
            .into_iter()
            .next()
            .map(|file| file.filename)
            .ok_or_else(|| FsError::Io("empty realpath response".into()))
    }

    async fn list(&self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let handle = self
            .raw
            .opendir(path)
            .await
            .map_err(|error| fs_error(error, path))?
            .handle;
        let mut entries = Vec::new();
        let mut error_out = None;
        loop {
            match self.raw.readdir(&handle).await {
                Ok(batch) => {
                    for file in batch.files {
                        if file.filename == "." || file.filename == ".." {
                            continue;
                        }
                        entries.push(DirEntry {
                            name: file.filename,
                            metadata: metadata(&file.attrs),
                        });
                    }
                }
                Err(error) if is_eof(&error) => break,
                Err(error) => {
                    error_out = Some(fs_error(error, path));
                    break;
                }
            }
        }
        // Always close the directory handle even on error to avoid leaking server handles.
        let _ = self.raw.close(handle).await;
        match error_out {
            Some(error) => Err(error),
            None => Ok(entries),
        }
    }

    async fn stat(&self, path: &str) -> Result<Metadata, FsError> {
        self.raw
            .stat(path)
            .await
            .map(|attrs| metadata(&attrs.attrs))
            .map_err(|error| fs_error(error, path))
    }

    async fn lstat(&self, path: &str) -> Result<Metadata, FsError> {
        self.raw
            .lstat(path)
            .await
            .map(|attrs| metadata(&attrs.attrs))
            .map_err(|error| fs_error(error, path))
    }

    async fn set_permissions(&self, path: &str, mode: u32) -> Result<(), FsError> {
        let attrs = FileAttributes {
            permissions: Some(mode & 0o7777),
            ..FileAttributes::empty()
        };
        self.raw
            .setstat(path, attrs)
            .await
            .map(|_| ())
            .map_err(|error| fs_error(error, path))
    }

    async fn mkdir(&self, path: &str) -> Result<(), FsError> {
        self.raw
            .mkdir(path, FileAttributes::empty())
            .await
            .map(|_| ())
            .map_err(|error| fs_error(error, path))
    }

    async fn remove_file(&self, path: &str) -> Result<(), FsError> {
        self.raw
            .remove(path)
            .await
            .map(|_| ())
            .map_err(|error| fs_error(error, path))
    }

    async fn remove_dir(&self, path: &str) -> Result<(), FsError> {
        self.raw
            .rmdir(path)
            .await
            .map(|_| ())
            .map_err(|error| fs_error(error, path))
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.raw
            .rename(from, to)
            .await
            .map(|_| ())
            .map_err(|error| fs_error(error, from))
    }

    async fn open_read(&self, path: &str) -> Result<FsReader, FsError> {
        let handle = self
            .raw
            .open(path, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(|error| fs_error(error, path))?
            .handle;
        let known_size = self
            .raw
            .fstat(&handle)
            .await
            .ok()
            .and_then(|attrs| attrs.attrs.size);
        Ok(Box::new(SftpReader::spawn(
            Arc::clone(&self.raw),
            handle,
            self.read_chunk,
            known_size,
        )))
    }

    async fn open_write(&self, path: &str) -> Result<FsWriter, FsError> {
        let handle = self
            .raw
            .open(
                path,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
                FileAttributes::empty(),
            )
            .await
            .map_err(|error| fs_error(error, path))?
            .handle;
        Ok(Box::new(SftpWriter::new(
            Arc::clone(&self.raw),
            handle,
            self.write_chunk,
        )))
    }

    async fn create_new_private(&self, path: &str) -> Result<FsWriter, FsError> {
        let attributes = FileAttributes {
            permissions: Some(0o600),
            ..FileAttributes::empty()
        };
        let handle = self
            .raw
            .open(
                path,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                attributes.clone(),
            )
            .await
            .map_err(|error| fs_error(error, path))?
            .handle;
        // Some servers ignore creation attributes. Require the private mode before returning a
        // writable stream, so no contents are written with broader permissions.
        if let Err(error) = self.raw.setstat(path, attributes).await {
            let _ = self.raw.close(handle).await;
            if let Err(cleanup) = self.raw.remove(path).await {
                tracing::warn!(%cleanup, path, "removing a private SFTP file failed");
            }
            return Err(fs_error(error, path));
        }
        Ok(Box::new(SftpWriter::new(
            Arc::clone(&self.raw),
            handle,
            self.write_chunk,
        )))
    }
}

/// Computes the remote file's lowercase hex SHA-256 digest using `sha256sum` or `shasum -a 256`.
/// Returns `Ok(None)` when the server lacks both tools or disallows exec.
pub async fn remote_sha256(
    connection: &Arc<SshConnection>,
    path: &str,
    cancel: CancellationToken,
) -> Result<Option<String>, SshError> {
    if !path.starts_with('/') || path.contains('\0') {
        return Err(SshError::Protocol(format!(
            "invalid remote path for sha256: {path:?}"
        )));
    }
    let quoted = posix_single_quote(path);
    let inner = format!(
        "(sha256sum -- {quoted} 2>/dev/null || shasum -a 256 -- {quoted} 2>/dev/null) | awk '{{print $1}}'"
    );
    let cmd = format!("sh -c {}", posix_single_quote(&inner));
    let output = match connection
        .exec_controlled(&cmd, 256, cancel, Some(Duration::from_secs(120)))
        .await
    {
        Ok(output) => output,
        Err(SshError::Channel(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let token = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(Some(token))
    } else {
        Ok(None)
    }
}

/// Builds a POSIX shell command that streams a `.tar.gz` archive of `name` inside `parent` to
/// stdout. When `with_hash` is true, tees the compressed stream through a temporary FIFO to
/// compute SHA-256 without consuming extra remote disk space and prints `ROVE_SHA256:<hex>` on
/// stderr.
pub fn build_tar_download_command(
    parent: &str,
    name: &str,
    with_hash: bool,
) -> Result<String, SshError> {
    if !parent.starts_with('/')
        || parent.contains('\0')
        || name.is_empty()
        || name.contains(['/', '\0'])
    {
        return Err(SshError::Protocol("invalid remote archive target".into()));
    }
    let q_parent = posix_single_quote(parent);
    let q_name = posix_single_quote(name);
    let inner = if !with_hash {
        format!("tar -czf - -C {q_parent} -- {q_name}")
    } else {
        format!(
            "d=$(mktemp -d) || exit 1; \
             trap 'rm -rf \"$d\"' EXIT HUP INT TERM; \
             mkfifo \"$d/p\" || exit 1; \
             (sha256sum < \"$d/p\" > \"$d/h\" 2>/dev/null || shasum -a 256 < \"$d/p\" > \"$d/h\" 2>/dev/null) & \
             hp=$!; \
             {{ tar -czf - -C {q_parent} -- {q_name}; printf '%s' \"$?\" > \"$d/rc\"; }} | tee \"$d/p\"; \
             wait \"$hp\"; \
             rc=$(cat \"$d/rc\" 2>/dev/null || echo 1); \
             if [ -s \"$d/h\" ]; then printf 'ROVE_SHA256:%s\\n' \"$(awk '{{print $1}}' \"$d/h\")\" >&2; fi; \
             exit \"$rc\""
        )
    };
    Ok(format!("sh -c {}", posix_single_quote(&inner)))
}

/// Builds a POSIX shell command that receives a `.tar.gz` archive on stdin and extracts it into
/// `dst_parent`. When `expected_sha256` is supplied, buffers the incoming archive into a remote
/// temporary file and verifies SHA-256 *before* extracting, deleting the temp file on exit.
pub fn build_tar_upload_command(
    dst_parent: &str,
    expected_sha256: Option<&str>,
) -> Result<String, SshError> {
    if !dst_parent.starts_with('/') || dst_parent.contains('\0') {
        return Err(SshError::Protocol("invalid remote upload directory".into()));
    }
    let q_parent = posix_single_quote(dst_parent);
    let inner = match expected_sha256 {
        None => format!("mkdir -p -- {q_parent} && tar -xzf - -C {q_parent}"),
        Some(expected) => {
            if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(SshError::Protocol("invalid sha256 digest".into()));
            }
            let expected = expected.to_ascii_lowercase();
            format!(
                "mkdir -p -- {q_parent} || exit 1; \
                 tmp=$(mktemp) || exit 1; \
                 trap 'rm -f \"$tmp\"' EXIT HUP INT TERM; \
                 cat > \"$tmp\" || exit 1; \
                 got=$(sha256sum \"$tmp\" 2>/dev/null || shasum -a 256 \"$tmp\" 2>/dev/null); \
                 got=$(printf '%s' \"$got\" | awk '{{print $1}}'); \
                 if [ -z \"$got\" ]; then printf 'ROVE_HASH_UNAVAILABLE\\n' >&2; exit 21; fi; \
                 if [ \"$got\" != '{expected}' ]; then printf 'ROVE_HASH_MISMATCH:%s\\n' \"$got\" >&2; exit 22; fi; \
                 tar -xzf \"$tmp\" -C {q_parent}"
            )
        }
    };
    Ok(format!("sh -c {}", posix_single_quote(&inner)))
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

    #[test]
    fn tar_command_builders_quote_and_validate() {
        assert!(build_tar_download_command("rel", "dir", false).is_err());
        assert!(build_tar_download_command("/tmp", "a/b", false).is_err());
        let plain = build_tar_download_command("/tmp/my dir", "proj", false).unwrap();
        assert!(plain.contains("tar -czf -"));
        let hashed = build_tar_download_command("/tmp", "proj", true).unwrap();
        assert!(hashed.contains("ROVE_SHA256:"));
        let up = build_tar_upload_command("/data/dest", Some(&"a".repeat(64))).unwrap();
        assert!(up.contains("ROVE_HASH_MISMATCH:"));
        assert!(build_tar_upload_command("/data/dest", Some("bad")).is_err());
    }
}
