//! Copies files and directory trees between two [`FileSystem`]s with bounded concurrency, progress
//! events and cancellation.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::stream::{self, StreamExt, TryStreamExt};
use parking_lot::Mutex;
use rove_kernel::{Event, EventBus};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{EntryKind, FileSystem, FsError, Metadata};

/// `[plugin.fs]` configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TransferConfig {
    /// Transfers running at the same time (1–16); the rest wait in the queue.
    pub max_concurrent: usize,
    /// Copy buffer per transfer, KiB (16–4096).
    pub buffer_kib: usize,
    /// Minimum interval between progress events of one transfer, milliseconds (50–5000).
    pub progress_interval_ms: u64,
}

impl Default for TransferConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 3,
            buffer_kib: 256,
            progress_interval_ms: 200,
        }
    }
}

impl TransferConfig {
    /// Checks every field against its documented range.
    pub fn validate(&self) -> Result<(), String> {
        let check = |name: &str, value: u64, min: u64, max: u64| {
            if (min..=max).contains(&value) {
                Ok(())
            } else {
                Err(format!("{name} must be {min}..={max}, got {value}"))
            }
        };
        check("max_concurrent", self.max_concurrent as u64, 1, 16)?;
        check("buffer_kib", self.buffer_kib as u64, 16, 4096)?;
        check("progress_interval_ms", self.progress_interval_ms, 50, 5000)
    }
}

/// Identifier of a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TransferId(Uuid);

impl fmt::Display for TransferId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for TransferId {
    type Err = FsError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(text)
            .map(Self)
            .map_err(|_| FsError::InvalidPath(format!("invalid transfer id {text:?}")))
    }
}

/// What to do when the destination name already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    /// Replace the existing file; directories are merged.
    Overwrite,
    /// Pick a free name: `name (1).ext`, `name (2).ext`, ….
    Rename,
    /// Leave the destination alone and finish without copying.
    Skip,
}

/// One item to copy: `src_path` (a file or directory) into the directory `dst_dir`.
pub struct TransferRequest {
    /// Source file system.
    pub src: Arc<dyn FileSystem>,
    /// Source file or directory.
    pub src_path: String,
    /// Destination file system.
    pub dst: Arc<dyn FileSystem>,
    /// Existing destination directory.
    pub dst_dir: String,
    /// Name collision policy for the top-level item.
    pub conflict: Conflict,
    /// Caller-defined label carried in every update, such as `upload`.
    pub tag: String,
}

/// Lifecycle of a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// Waiting for a free slot.
    Queued,
    /// Copying.
    Running,
    /// Finished; `skipped` tells whether anything was copied.
    Done,
    /// Stopped by an error.
    Failed,
    /// Stopped by [`TransferQueue::cancel`].
    Cancelled,
}

/// Finer-grained stage reported while a transfer runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferPhase {
    /// Waiting for a transfer slot.
    Queued,
    /// Walking a directory tree to discover files and sizes.
    Scanning,
    /// Copying file or archive bytes.
    Transferring,
    /// Verifying SHA-256 digest before finalizing.
    Verifying,
    /// Extracting an archive into the destination.
    Extracting,
    /// Finished (done, failed, or cancelled).
    Done,
}

impl TransferState {
    /// Returns `true` for states that no longer change.
    pub fn is_final(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// Live event: the state or progress of a transfer changed. Also the row type of
/// [`TransferQueue::list`].
#[derive(Debug, Clone, Serialize)]
pub struct TransferUpdate {
    /// Transfer identifier.
    pub id: TransferId,
    /// The request's tag.
    pub tag: String,
    /// Top-level item name.
    pub name: String,
    /// Source provider label.
    pub src_label: String,
    /// Source path.
    pub src_path: String,
    /// Destination provider label.
    pub dst_label: String,
    /// Destination path of the top-level item; empty until resolved.
    pub dst_path: String,
    /// Current state.
    pub state: TransferState,
    /// Current stage within the lifecycle.
    pub phase: TransferPhase,
    /// Bytes copied so far.
    pub bytes_done: u64,
    /// Bytes to copy; updated incrementally while scanning directories.
    pub bytes_total: u64,
    /// Files copied so far.
    pub files_done: u64,
    /// Files to copy; updated incrementally while scanning directories.
    pub files_total: u64,
    /// The destination existed and [`Conflict::Skip`] applied.
    pub skipped: bool,
    /// Failure reason when `state` is `failed`.
    pub error: Option<FsError>,
}
impl Event for TransferUpdate {}

struct Job {
    update: TransferUpdate,
    cancel: CancellationToken,
}

type Jobs = Arc<Mutex<HashMap<TransferId, Job>>>;

/// Runs transfers. At most `max_concurrent` copy at a time; the others wait as `queued`.
pub struct TransferQueue {
    config: TransferConfig,
    events: EventBus,
    permits: Arc<Semaphore>,
    /// Current limit on concurrent copies; see [`TransferQueue::set_max_concurrent`].
    limit: Mutex<usize>,
    jobs: Jobs,
    reserved: Reserved,
}

/// Destination paths claimed by running transfers, as (file system label, path), the path
/// lowercased on file systems that fold case. Two transfers never pick the same top-level
/// destination, so "rename" cannot make them overwrite each other.
type Reserved = Arc<Mutex<std::collections::HashSet<(String, String)>>>;

/// Releases a reserved destination when the transfer ends.
pub struct TransferReservation {
    reserved: Reserved,
    key: (String, String),
}

impl Drop for TransferReservation {
    fn drop(&mut self) {
        self.reserved.lock().remove(&self.key);
    }
}

/// Context passed to custom transfer executors (such as compressed archive transfers) so they
/// share the queue's concurrency budget, destination reservation, progress throttling, and
/// cancellation with standard SFTP/local copies.
pub struct TransferContext {
    progress: Arc<ProgressSink>,
    buffer: usize,
    cancel: CancellationToken,
    reserved: Reserved,
}

impl TransferContext {
    pub fn id(&self) -> TransferId {
        self.progress.id()
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    pub fn set_phase(&self, phase: TransferPhase) {
        self.progress.publish_now(|update| {
            update.phase = phase;
        });
    }

    pub fn set_dst_path(&self, dst_path: String) {
        self.progress.publish_now(|update| {
            update.dst_path = dst_path;
        });
    }

    pub fn dst_path(&self) -> String {
        self.progress.inner.lock().update.dst_path.clone()
    }

    pub fn is_skipped(&self) -> bool {
        self.progress.inner.lock().update.skipped
    }

    pub fn set_skipped(&self) {
        self.progress.publish_now(|update| {
            update.skipped = true;
        });
    }

    pub fn set_totals(&self, files_total: u64, bytes_total: u64) {
        self.progress.publish_now(|update| {
            update.files_total = files_total;
            update.bytes_total = bytes_total;
        });
    }

    pub fn add_bytes_done(&self, delta: u64) {
        self.progress.update_throttled(|update| {
            update.bytes_done += delta;
        });
    }

    pub fn set_counts_done(&self, files_done: u64, bytes_done: u64, files_total: u64, bytes_total: u64) {
        self.progress.publish_now(|update| {
            update.files_done = files_done;
            update.bytes_done = bytes_done;
            update.files_total = files_total;
            update.bytes_total = bytes_total;
        });
    }

    /// Resolves and reserves the destination path for `request`, honoring `Conflict`.
    pub async fn resolve_destination(
        &self,
        request: &TransferRequest,
        src_kind: EntryKind,
    ) -> Result<Option<(String, TransferReservation)>, FsError> {
        let runner = Runner {
            progress: self.progress.clone(),
            buffer: self.buffer,
            cancel: self.cancel.clone(),
            reserved: self.reserved.clone(),
        };
        runner.destination(request, src_kind).await
    }

    /// Executes the standard tree/file copy path using this transfer's existing ID and progress.
    pub async fn run_standard(&self, request: &TransferRequest) -> Result<(), FsError> {
        let mut runner = Runner {
            progress: self.progress.clone(),
            buffer: self.buffer,
            cancel: self.cancel.clone(),
            reserved: self.reserved.clone(),
        };
        runner.set_state(TransferState::Running, TransferPhase::Scanning);
        runner.run(request).await
    }
}

impl TransferQueue {
    /// Creates a queue that reports progress on `events`.
    pub fn new(config: TransferConfig, events: EventBus) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(config.max_concurrent)),
            limit: Mutex::new(config.max_concurrent),
            config,
            events,
            jobs: Arc::default(),
            reserved: Arc::default(),
        }
    }

    /// Changes how many transfers copy at the same time (clamped to 1–16). A higher limit starts
    /// waiting transfers at once; a lower one takes effect as running transfers finish, without
    /// interrupting them. Must be called inside a Tokio runtime when lowering the limit.
    pub fn set_max_concurrent(&self, max: usize) {
        let max = max.clamp(1, 16);
        let mut limit = self.limit.lock();
        match max.cmp(&*limit) {
            std::cmp::Ordering::Greater => self.permits.add_permits(max - *limit),
            std::cmp::Ordering::Less => {
                // Withdraw the surplus permits as they come back from running transfers.
                let surplus = u32::try_from(*limit - max).unwrap_or(u32::MAX);
                let permits = self.permits.clone();
                tokio::spawn(async move {
                    if let Ok(taken) = permits.acquire_many_owned(surplus).await {
                        taken.forget();
                    }
                });
            }
            std::cmp::Ordering::Equal => {}
        }
        *limit = max;
    }

    /// Queues `request` and returns its identifier. Must be called inside a Tokio runtime.
    pub fn enqueue(&self, request: TransferRequest) -> TransferId {
        let id = TransferId(Uuid::now_v7());
        let update = TransferUpdate {
            id,
            tag: request.tag.clone(),
            name: basename(&request.src_path),
            src_label: request.src.label(),
            src_path: request.src_path.clone(),
            dst_label: request.dst.label(),
            dst_path: String::new(),
            state: TransferState::Queued,
            phase: TransferPhase::Queued,
            bytes_done: 0,
            bytes_total: 0,
            files_done: 0,
            files_total: 0,
            skipped: false,
            error: None,
        };
        let cancel = CancellationToken::new();
        self.jobs.lock().insert(
            id,
            Job {
                update: update.clone(),
                cancel: cancel.clone(),
            },
        );
        self.events.emit(&update);
        let progress = Arc::new(ProgressSink::new(
            update,
            self.jobs.clone(),
            self.events.clone(),
            Duration::from_millis(self.config.progress_interval_ms),
        ));
        let mut runner = Runner {
            progress,
            buffer: self.config.buffer_kib * 1024,
            cancel,
            reserved: self.reserved.clone(),
        };
        let permits = self.permits.clone();
        tokio::spawn(async move {
            let permit = tokio::select! {
                () = runner.cancel.cancelled() => None,
                permit = permits.acquire_owned() => permit.ok(),
            };
            let result = match permit {
                Some(_permit) => {
                    runner.set_state(TransferState::Running, TransferPhase::Scanning);
                    runner.run(&request).await
                }
                None => Err(FsError::Cancelled),
            };
            runner.finish(result);
        });
        id
    }

    /// Queues a custom transfer executor while keeping full queue concurrency, progress events,
    /// and cancellation semantics.
    pub fn enqueue_custom<F, Fut>(&self, request: TransferRequest, work: F) -> TransferId
    where
        F: FnOnce(TransferContext, TransferRequest) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), FsError>> + Send + 'static,
    {
        let id = TransferId(Uuid::now_v7());
        let update = TransferUpdate {
            id,
            tag: request.tag.clone(),
            name: basename(&request.src_path),
            src_label: request.src.label(),
            src_path: request.src_path.clone(),
            dst_label: request.dst.label(),
            dst_path: String::new(),
            state: TransferState::Queued,
            phase: TransferPhase::Queued,
            bytes_done: 0,
            bytes_total: 0,
            files_done: 0,
            files_total: 0,
            skipped: false,
            error: None,
        };
        let cancel = CancellationToken::new();
        self.jobs.lock().insert(
            id,
            Job {
                update: update.clone(),
                cancel: cancel.clone(),
            },
        );
        self.events.emit(&update);
        let progress = Arc::new(ProgressSink::new(
            update,
            self.jobs.clone(),
            self.events.clone(),
            Duration::from_millis(self.config.progress_interval_ms),
        ));
        let buffer = self.config.buffer_kib * 1024;
        let reserved = self.reserved.clone();
        let permits = self.permits.clone();
        tokio::spawn(async move {
            let permit = tokio::select! {
                () = cancel.cancelled() => None,
                permit = permits.acquire_owned() => permit.ok(),
            };
            let result = match permit {
                Some(_permit) => {
                    progress.publish_now(|u| {
                        u.state = TransferState::Running;
                        u.phase = TransferPhase::Scanning;
                    });
                    let ctx = TransferContext {
                        progress: progress.clone(),
                        buffer,
                        cancel: cancel.clone(),
                        reserved,
                    };
                    work(ctx, request).await
                }
                None => Err(FsError::Cancelled),
            };
            progress.publish_now(|update| {
                update.phase = TransferPhase::Done;
                update.state = match result {
                    Ok(()) => TransferState::Done,
                    Err(FsError::Cancelled) => TransferState::Cancelled,
                    Err(error) => {
                        update.error = Some(error);
                        TransferState::Failed
                    }
                };
            });
        });
        id
    }

    /// Cancels a queued or running transfer. Returns `false` when it is unknown or finished.
    pub fn cancel(&self, id: TransferId) -> bool {
        match self.jobs.lock().get(&id) {
            Some(job) if !job.update.state.is_final() => {
                job.cancel.cancel();
                true
            }
            _ => false,
        }
    }

    /// Cancels every unfinished transfer.
    pub fn cancel_all(&self) {
        for job in self.jobs.lock().values() {
            job.cancel.cancel();
        }
    }

    /// Returns every known transfer, oldest first.
    pub fn list(&self) -> Vec<TransferUpdate> {
        let mut rows: Vec<_> = self
            .jobs
            .lock()
            .values()
            .map(|job| job.update.clone())
            .collect();
        rows.sort_by_key(|row| row.id.0);
        rows
    }

    /// Forgets finished transfers.
    pub fn clear_finished(&self) {
        self.jobs
            .lock()
            .retain(|_, job| !job.update.state.is_final());
    }
}

/// Last path component, accepting both `/` and `\` separators.
fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

/// Fails when overwriting would put a directory in place of a file or a file in place of a
/// directory: replacing a directory would move its whole content away.
fn check_same_kind(path: &str, wanted: EntryKind, existing: EntryKind) -> Result<(), FsError> {
    let is_dir = |kind| kind == EntryKind::Dir;
    if is_dir(wanted) != is_dir(existing) {
        return Err(FsError::AlreadyExists(format!(
            "{path} exists as a {}",
            if is_dir(existing) {
                "directory"
            } else {
                "file"
            }
        )));
    }
    Ok(())
}

/// Joins `name` to `dir` on `fs`, refusing names that are not a single component (`..`,
/// separators) or that the platform would not place directly inside `dir` (a Windows drive prefix
/// such as `C:x`).
fn child_path(fs: &dyn FileSystem, dir: &str, name: &str) -> Result<String, FsError> {
    crate::validate_name(name)?;
    let path = fs.join(dir, name);
    let parent = fs.parent(&path);
    let normalize = |path: &str| path.trim_end_matches(['/', '\\']).to_owned();
    if parent.as_deref().map(normalize) != Some(normalize(dir)) || basename(&path) != name {
        return Err(FsError::InvalidPath(name.to_owned()));
    }
    Ok(path)
}

/// `report.txt` + 2 → `report (2).txt`; names without an extension or starting with a dot get the
/// suffix at the end.
fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({n})"),
    }
}

const SCAN_CONCURRENCY: usize = 4;
const FILE_CONCURRENCY: usize = 4;
const MAX_SCAN_DEPTH: usize = 128;

struct FileStep {
    src: String,
    dst: String,
    size: u64,
}

struct Plan {
    dirs: Vec<String>,
    files: Vec<FileStep>,
}

struct ProgressInner {
    update: TransferUpdate,
    last_emit: Instant,
}

struct ProgressSink {
    inner: Mutex<ProgressInner>,
    jobs: Jobs,
    events: EventBus,
    interval: Duration,
}

impl ProgressSink {
    fn new(update: TransferUpdate, jobs: Jobs, events: EventBus, interval: Duration) -> Self {
        Self {
            inner: Mutex::new(ProgressInner {
                update,
                last_emit: Instant::now(),
            }),
            jobs,
            events,
            interval,
        }
    }

    fn id(&self) -> TransferId {
        self.inner.lock().update.id
    }

    fn name(&self) -> String {
        self.inner.lock().update.name.clone()
    }

    fn publish_now(&self, mutate: impl FnOnce(&mut TransferUpdate)) {
        let snapshot = {
            let mut guard = self.inner.lock();
            mutate(&mut guard.update);
            guard.last_emit = Instant::now();
            guard.update.clone()
        };
        if let Some(job) = self.jobs.lock().get_mut(&snapshot.id) {
            job.update = snapshot.clone();
        }
        self.events.emit(&snapshot);
    }

    fn update_throttled(&self, mutate: impl FnOnce(&mut TransferUpdate)) {
        let maybe_snapshot = {
            let mut guard = self.inner.lock();
            mutate(&mut guard.update);
            if guard.last_emit.elapsed() >= self.interval {
                guard.last_emit = Instant::now();
                Some(guard.update.clone())
            } else {
                None
            }
        };
        if let Some(snapshot) = maybe_snapshot {
            if let Some(job) = self.jobs.lock().get_mut(&snapshot.id) {
                job.update = snapshot.clone();
            }
            self.events.emit(&snapshot);
        }
    }
}

struct Runner {
    progress: Arc<ProgressSink>,
    buffer: usize,
    cancel: CancellationToken,
    reserved: Reserved,
}

impl Runner {
    fn set_state(&mut self, state: TransferState, phase: TransferPhase) {
        self.progress.publish_now(|update| {
            update.state = state;
            update.phase = phase;
        });
    }

    fn finish(&mut self, result: Result<(), FsError>) {
        self.progress.publish_now(|update| {
            update.phase = TransferPhase::Done;
            update.state = match result {
                Ok(()) => TransferState::Done,
                Err(FsError::Cancelled) => TransferState::Cancelled,
                Err(error) => {
                    update.error = Some(error);
                    TransferState::Failed
                }
            };
        });
    }

    fn check(&self) -> Result<(), FsError> {
        if self.cancel.is_cancelled() {
            Err(FsError::Cancelled)
        } else {
            Ok(())
        }
    }

    async fn exists(fs: &dyn FileSystem, path: &str) -> Result<bool, FsError> {
        match fs.stat(path).await {
            Ok(_) => Ok(true),
            Err(FsError::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Claims `path` on the destination for this transfer; `None` when another running transfer
    /// holds it.
    fn reserve(&self, request: &TransferRequest, path: &str) -> Option<TransferReservation> {
        let path = if request.dst.folds_case() {
            path.to_lowercase()
        } else {
            path.to_owned()
        };
        let key = (request.dst.label(), path);
        self.reserved
            .lock()
            .insert(key.clone())
            .then(|| TransferReservation {
                reserved: self.reserved.clone(),
                key,
            })
    }

    /// Picks and reserves the destination path of the top-level item, or `None` to skip. A path
    /// another running transfer reserved counts as taken. Overwriting refuses to replace a file
    /// with a directory or a directory with a file.
    async fn destination(
        &self,
        request: &TransferRequest,
        src_kind: EntryKind,
    ) -> Result<Option<(String, TransferReservation)>, FsError> {
        let dst = request.dst.as_ref();
        let name = self.progress.name();
        let path = child_path(dst, &request.dst_dir, &name)?;
        let existing = match dst.stat(&path).await {
            Ok(metadata) => Some(metadata.kind),
            Err(FsError::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        match (existing, request.conflict) {
            (None, _) | (Some(_), Conflict::Overwrite) => {
                if let Some(kind) = existing {
                    check_same_kind(&path, src_kind, kind)?;
                }
                match self.reserve(request, &path) {
                    Some(reservation) => Ok(Some((path, reservation))),
                    // Another transfer is writing this name right now.
                    None if request.conflict == Conflict::Rename => {
                        self.renamed(request, &name).await
                    }
                    None if request.conflict == Conflict::Skip => Ok(None),
                    None => Err(FsError::AlreadyExists(path)),
                }
            }
            (Some(_), Conflict::Skip) => Ok(None),
            (Some(_), Conflict::Rename) => self.renamed(request, &name).await,
        }
    }

    /// The first free `name (n).ext` in the destination directory, reserved.
    async fn renamed(
        &self,
        request: &TransferRequest,
        name: &str,
    ) -> Result<Option<(String, TransferReservation)>, FsError> {
        let dst = request.dst.as_ref();
        for n in 1..=999 {
            let candidate = child_path(dst, &request.dst_dir, &numbered(name, n))?;
            if Self::exists(dst, &candidate).await? {
                continue;
            }
            if let Some(reservation) = self.reserve(request, &candidate) {
                return Ok(Some((candidate, reservation)));
            }
        }
        Err(FsError::AlreadyExists(dst.join(&request.dst_dir, name)))
    }

    /// Expands the source into directory and file steps, parents before children, with bounded
    /// concurrent directory listing, depth cycle guard, live scan progress, and cancellation.
    async fn plan(
        &mut self,
        request: &TransferRequest,
        top: Metadata,
        dst_path: &str,
    ) -> Result<Plan, FsError> {
        let src = request.src.clone();
        let dst = request.dst.as_ref();
        if top.kind != EntryKind::Dir {
            self.progress.publish_now(|update| {
                update.files_total = 1;
                update.bytes_total = top.size;
            });
            return Ok(Plan {
                dirs: Vec::new(),
                files: vec![FileStep {
                    src: request.src_path.clone(),
                    dst: dst_path.to_owned(),
                    size: top.size,
                }],
            });
        }
        let mut dirs = vec![dst_path.to_owned()];
        let mut files = Vec::new();
        let mut pending = VecDeque::from([(request.src_path.clone(), dst_path.to_owned(), 0usize)]);
        let cancel = self.cancel.clone();

        while !pending.is_empty() {
            self.check()?;
            let mut wave = Vec::with_capacity(SCAN_CONCURRENCY);
            while wave.len() < SCAN_CONCURRENCY {
                let Some(item) = pending.pop_front() else {
                    break;
                };
                wave.push(item);
            }

            let listed = tokio::select! {
                () = cancel.cancelled() => return Err(FsError::Cancelled),
                res = stream::iter(wave)
                    .map(|(src_dir, dst_dir, depth)| {
                        let src = src.clone();
                        async move {
                            let entries = src.list(&src_dir).await?;
                            Ok::<_, FsError>((src_dir, dst_dir, depth, entries))
                        }
                    })
                    .buffer_unordered(SCAN_CONCURRENCY)
                    .try_collect::<Vec<_>>() => res?,
            };

            let mut added_files = 0u64;
            let mut added_bytes = 0u64;
            for (src_dir, dst_dir, depth, entries) in listed {
                self.check()?;
                for entry in entries {
                    // Names come from the source (possibly a remote server) and must stay one
                    // component below the destination directory.
                    let dst_child = child_path(dst, &dst_dir, &entry.name)?;
                    let src_child = src.join(&src_dir, &entry.name);
                    let metadata = match entry.metadata.kind {
                        // Follow links to files; linked directories are skipped to avoid cycles.
                        EntryKind::Symlink => {
                            let target = tokio::select! {
                                () = cancel.cancelled() => return Err(FsError::Cancelled),
                                res = src.stat(&src_child) => res,
                            };
                            match target {
                                Ok(target) if target.kind == EntryKind::File => target,
                                _ => continue,
                            }
                        }
                        EntryKind::Other => continue,
                        _ => entry.metadata,
                    };
                    if metadata.kind == EntryKind::Dir {
                        if depth >= MAX_SCAN_DEPTH {
                            return Err(FsError::InvalidPath(format!(
                                "directory tree exceeded max depth ({MAX_SCAN_DEPTH}): {src_child}"
                            )));
                        }
                        dirs.push(dst_child.clone());
                        pending.push_back((src_child, dst_child, depth + 1));
                    } else {
                        added_files += 1;
                        added_bytes += metadata.size;
                        files.push(FileStep {
                            src: src_child,
                            dst: dst_child,
                            size: metadata.size,
                        });
                    }
                }
            }
            if added_files > 0 || added_bytes > 0 {
                self.progress.update_throttled(|update| {
                    update.files_total += added_files;
                    update.bytes_total += added_bytes;
                });
            }
        }
        Ok(Plan { dirs, files })
    }

    async fn run(&mut self, request: &TransferRequest) -> Result<(), FsError> {
        let top = tokio::select! {
            () = self.cancel.cancelled() => return Err(FsError::Cancelled),
            res = request.src.stat(&request.src_path) => res?,
        };
        let Some((dst_path, _reservation)) = self.destination(request, top.kind).await? else {
            self.progress.publish_now(|update| {
                update.skipped = true;
            });
            return Ok(());
        };
        self.progress.publish_now(|update| {
            update.dst_path = dst_path.clone();
        });
        let plan = self.plan(request, top, &dst_path).await?;
        self.progress.publish_now(|update| {
            update.phase = TransferPhase::Transferring;
            update.files_total = plan.files.len() as u64;
            update.bytes_total = plan.files.iter().map(|f| f.size).sum();
        });
        for dir in &plan.dirs {
            self.check()?;
            if let Err(error) = request.dst.mkdir(dir).await {
                // An existing directory is merged into (some SFTP servers report it as
                // a generic failure); anything else in its place is an error.
                match request.dst.stat(dir).await {
                    Ok(existing) => check_same_kind(dir, EntryKind::Dir, existing.kind)?,
                    Err(_) => return Err(error),
                }
            }
        }
        let concurrency = if plan.files.len() > 1 {
            FILE_CONCURRENCY
        } else {
            1
        };
        let group_cancel = self.cancel.child_token();
        let buffer = self.buffer;
        let progress = self.progress.clone();
        let src_fs = request.src.clone();
        let dst_fs = request.dst.clone();
        let conflict = request.conflict;
        let copy_result = stream::iter(plan.files.into_iter().enumerate())
            .map(|(index, step)| {
                let progress = progress.clone();
                let cancel = group_cancel.clone();
                let src_fs = src_fs.clone();
                let dst_fs = dst_fs.clone();
                async move {
                    if cancel.is_cancelled() {
                        return Err(FsError::Cancelled);
                    }
                    let res = copy_file_item(
                        &progress,
                        &cancel,
                        buffer,
                        src_fs.as_ref(),
                        dst_fs.as_ref(),
                        conflict,
                        &step.src,
                        &step.dst,
                        index,
                    )
                    .await;
                    if res.is_err() {
                        cancel.cancel();
                    } else {
                        progress.update_throttled(|update| {
                            update.files_done += 1;
                        });
                    }
                    res
                }
            })
            .buffer_unordered(concurrency)
            .try_collect::<Vec<()>>()
            .await;
        copy_result?;
        Ok(())
    }
}

/// Copies `src` to a temporary file beside `dst`, then moves it over `dst`. The temporary file
/// gets an existing `dst`'s permissions before any data is written, so the copy is never more
/// readable than the file it replaces. A failure at any point leaves an existing `dst`
/// untouched and removes only the temporary file.
#[allow(clippy::too_many_arguments)]
async fn copy_file_item(
    progress: &ProgressSink,
    cancel: &CancellationToken,
    buffer_len: usize,
    src_fs: &dyn FileSystem,
    dst_fs: &dyn FileSystem,
    conflict: Conflict,
    src: &str,
    dst: &str,
    index: usize,
) -> Result<(), FsError> {
    let dir = dst_fs
        .parent(dst)
        .ok_or_else(|| FsError::InvalidPath(dst.to_owned()))?;
    let name: String = basename(dst).chars().take(100).collect();
    let temp = dst_fs.join(&dir, &format!(".{name}.{}.{index}.part", progress.id()));
    let keep_mode = match dst_fs.stat(dst).await {
        Ok(existing) => {
            check_same_kind(dst, EntryKind::File, existing.kind)?;
            // Only "overwrite" replaces files; with "rename" or "skip" a file that appeared
            // meanwhile is left alone.
            if conflict != Conflict::Overwrite {
                return Err(FsError::AlreadyExists(dst.to_owned()));
            }
            existing.permissions
        }
        Err(FsError::NotFound(_)) => None,
        Err(error) => return Err(error),
    };
    let result = match copy_stream(progress, cancel, buffer_len, src_fs, dst_fs, src, &temp, keep_mode).await {
        Ok(()) => crate::replace::replace_file(dst_fs, &temp, dst, &format!("{temp}.old")).await,
        Err(error) => Err(error),
    };
    if result.is_err()
        && let Err(cleanup) = dst_fs.remove_file(&temp).await
        && !matches!(cleanup, FsError::NotFound(_))
    {
        tracing::debug!(%cleanup, temp, "removing temporary file failed");
    }
    result
}

/// Copies `src` to `dst`. With `mode`, `dst` gets those permissions right after it is created,
/// before data is written.
#[allow(clippy::too_many_arguments)]
async fn copy_stream(
    progress: &ProgressSink,
    cancel: &CancellationToken,
    buffer_len: usize,
    src_fs: &dyn FileSystem,
    dst_fs: &dyn FileSystem,
    src: &str,
    dst: &str,
    mode: Option<u32>,
) -> Result<(), FsError> {
    let mut reader = tokio::select! {
        () = cancel.cancelled() => return Err(FsError::Cancelled),
        res = src_fs.open_read(src) => res?,
    };
    let mut writer = tokio::select! {
        () = cancel.cancelled() => return Err(FsError::Cancelled),
        res = dst_fs.open_write(dst) => res?,
    };
    if let Some(mode) = mode {
        dst_fs.set_permissions(dst, mode).await?;
    }
    let mut buffer = vec![0; buffer_len];
    loop {
        let read = tokio::select! {
            () = cancel.cancelled() => return Err(FsError::Cancelled),
            read = reader.read(&mut buffer) => read.map_err(|error| FsError::from_io(&error, src))?,
        };
        if read == 0 {
            break;
        }
        tokio::select! {
            () = cancel.cancelled() => return Err(FsError::Cancelled),
            written = writer.write_all(&buffer[..read]) => {
                written.map_err(|error| FsError::from_io(&error, dst))?;
            }
        }
        progress.update_throttled(|update| {
            update.bytes_done += read as u64;
        });
    }
    writer
        .shutdown()
        .await
        .map_err(|error| FsError::from_io(&error, dst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basename_and_numbering() {
        assert_eq!(basename("/a/b.txt"), "b.txt");
        assert_eq!(basename("/a/dir/"), "dir");
        assert_eq!(basename(r"C:\x\y.log"), "y.log");
        assert_eq!(numbered("b.txt", 1), "b (1).txt");
        assert_eq!(numbered("archive.tar.gz", 2), "archive.tar (2).gz");
        assert_eq!(numbered(".bashrc", 1), ".bashrc (1)");
        assert_eq!(numbered("dir", 3), "dir (3)");
    }

    #[test]
    fn config_ranges() {
        assert!(TransferConfig::default().validate().is_ok());
        let config = TransferConfig {
            max_concurrent: 0,
            ..TransferConfig::default()
        };
        assert!(config.validate().is_err());
    }
}
