//! One AI session: an agent conversation bound to one host. Every operation the agent asks for —
//! through ACP or the built-in MCP tools — is assessed, decided by the session's [`Policy`],
//! approved by the user when needed, run on the [`Host`], and reported as [`AiEvent`]s, from which
//! the app shows progress and records the audit trail.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, oneshot, watch};

use crate::acp::{
    self, Client, ClientError, PermissionOption, PermissionOutcome, SessionUpdate, TerminalState,
    ToolCall, ToolContent,
};
use crate::host::{self, CommandOutput, Entry, Host, HostError, Limits, shell_quote};
use crate::policy::{Answer, Decision, Mode, Operation, Policy, ToolKind};
use crate::risk::{self, Assessment, Rules};

fn is_false(value: &bool) -> bool {
    !*value
}

/// Why the auto mode's judge did not let an operation run, so the user was asked.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewNote {
    /// The judge would not allow it, or was not sure enough.
    Declined {
        reviewer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        #[serde(default, skip_serializing_if = "is_false")]
        low_confidence: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// No judge is set up (no model provider or key).
    NoJudge,
    /// The judge failed or did not answer in time.
    Failed {
        reviewer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// What runs is not shown in full (a script, a computed command): only the user decides.
    Opaque,
    /// Dangerous operations are always the user's.
    Dangerous,
}

/// What happened in a session, for the UI and the audit trail.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AiEvent {
    /// The agent streamed something.
    Update { update: SessionUpdate },
    /// An operation waits for the user's answer through [`AiSession::answer`].
    Approval {
        request_id: u64,
        operation: Operation,
        assessment: Assessment,
        /// "Allow for this session" may be offered.
        rememberable: bool,
        /// One of the agent's own tools, which runs on this machine whatever the session's host.
        agent_tool: bool,
        /// In the auto mode, why the judge did not let it run.
        review: Option<ReviewNote>,
    },
    /// An approval was answered (`None`: withdrawn because the turn was cancelled).
    Approved {
        request_id: u64,
        answer: Option<Answer>,
    },
    /// A reviewer looked at an operation before the user would have been asked; `allowed` when
    /// it runs on the reviewer's word.
    Reviewed {
        operation: Operation,
        reviewer: String,
        allowed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// An operation was authorized and is currently executing.
    Executing {
        operation_id: u64,
        operation: Operation,
        assessment: Assessment,
        approved: bool,
    },
    /// An operation ran, or was refused, on the session's host.
    Executed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_id: Option<u64>,
        operation: Operation,
        assessment: Assessment,
        /// `true` when it ran after the user approved it rather than by policy.
        approved: bool,
        outcome: Outcome,
    },
}

/// The result of an operation, as recorded.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    Command {
        output: CommandOutput,
    },
    /// The agent's own tool was allowed to run (on this machine).
    AgentTool,
    Read {
        #[serde(skip)]
        content: String,
        bytes: usize,
        sha256: String,
        truncated: bool,
    },
    Written {
        #[serde(skip)]
        content: String,
        bytes: usize,
        sha256: String,
        previous_sha256: Option<String>,
        lines_before: usize,
        lines_after: usize,
    },
    Listed {
        entries: usize,
    },
    WebSearch {
        provider: String,
        results: usize,
        #[serde(skip)]
        content: String,
    },
    Denied,
    Failed {
        error: String,
    },
}

/// Why a write approved by the user was not made.
const CHANGED_WHILE_WAITING: &str =
    "the file changed while waiting for approval, and the change no longer applies; read it again";

/// Receives a session's events.
pub type EventSink = Arc<dyn Fn(AiEvent) + Send + Sync>;

/// The worker owns the completion even if the turn awaiting it is cancelled.
struct Execution {
    sink: EventSink,
    operation_id: u64,
    approved: bool,
    pending: Option<(Operation, Assessment)>,
}

impl Execution {
    fn finish(mut self, outcome: Outcome) {
        self.report(outcome);
    }

    fn report(&mut self, outcome: Outcome) {
        if let Some((operation, assessment)) = self.pending.take() {
            (self.sink)(AiEvent::Executed {
                operation_id: Some(self.operation_id),
                operation,
                assessment,
                approved: self.approved,
                outcome,
            });
        }
    }
}

impl Drop for Execution {
    fn drop(&mut self) {
        if self.pending.is_some() {
            self.report(Outcome::Failed {
                error: "operation interrupted, outcome unknown".into(),
            });
        }
    }
}

/// Gives the recent text of the user's terminal on the session's host, for the agent to see.
#[async_trait]
pub trait TerminalSource: Send + Sync {
    /// The last `lines` lines, or `None` when no terminal of the host is open.
    async fn recent(&self, lines: usize) -> Option<String>;
}

/// The notes RoveTerm keeps about the session's host (what runs there, what to watch for).
#[async_trait]
pub trait NotesSource: Send + Sync {
    async fn read(&self) -> Result<String, String>;
    /// Replaces the notes; an empty text removes them.
    async fn write(&self, text: &str) -> Result<(), String>;
}

/// Read-only lookup over previous audited AI sessions on the same host.
#[async_trait]
pub trait HistorySource: Send + Sync {
    async fn recent_history(&self, query: Option<&str>, limit: usize) -> Result<String, String>;
}

/// Persistent AI agent memory, separate from user-authored host notes.
#[async_trait]
pub trait MemorySource: Send + Sync {
    async fn read(&self, scope: &str) -> Result<String, String>;
    async fn write(&self, scope: &str, text: &str) -> Result<(), String>;
}

/// Settings of one session.
#[derive(Debug, Clone, Default)]
pub struct SessionSettings {
    pub mode: Mode,
    pub rules: Rules,
    pub limits: Limits,
}

/// A command started with `terminal/create`.
struct Job {
    cancel: tokio_util::sync::CancellationToken,
    /// The result once it has ended; an error text when it failed to run.
    done: watch::Receiver<Option<Result<CommandOutput, String>>>,
    task: tokio::task::JoinHandle<()>,
}

pub struct AiSession {
    host: Arc<dyn Host>,
    policy: Mutex<Policy>,
    limits: Limits,
    sink: EventSink,
    /// The agent's id for this session, once known; requests for other sessions are refused.
    acp_session: std::sync::Mutex<Option<String>>,
    approvals: Mutex<HashMap<u64, oneshot::Sender<Answer>>>,
    next_id: AtomicU64,
    jobs: Mutex<HashMap<String, Job>>,
    stopping: Mutex<()>,
    commands: std::sync::Mutex<(
        tokio_util::sync::CancellationToken,
        tokio_util::task::TaskTracker,
    )>,
    terminal: OnceLock<Arc<dyn TerminalSource>>,
    /// The host's notes, for a saved host.
    notes: OnceLock<Arc<dyn NotesSource>>,
    /// Audited history lookup for earlier sessions on this host.
    history: OnceLock<Arc<dyn HistorySource>>,
    /// Persistent AI agent memory (host/local + global).
    memory: OnceLock<Arc<dyn MemorySource>>,
    /// External web search provider and default result count, when configured.
    web_search: std::sync::RwLock<Option<(Arc<dyn crate::search::WebSearchProvider>, usize)>>,
    /// The agent's tool calls by id, with every field reported so far: a permission request may
    /// name a call reported earlier and leave out what it does.
    calls: Mutex<HashMap<String, ToolCall>>,
    /// The agent is replaying an earlier conversation (`session/load`): RoveTerm shows that
    /// conversation from its own journal, so the replay is not reported again.
    replaying: std::sync::atomic::AtomicBool,
    /// In the auto mode, looks at ordinary modifications first; allows them at or above the
    /// confidence threshold.
    reviewer: std::sync::RwLock<Option<(Arc<dyn crate::review::Reviewer>, f64)>>,
    /// Operations refused in the unattended mode, for the user to decide later.
    deferred: std::sync::Mutex<Vec<String>>,
    /// A task's immutable upper bound, independent of interactive approval modes and grants.
    read_only_scope: AtomicBool,
    /// True when this session runs as an in-process sub-agent delegated by the fleet lead.
    parent_delegated: AtomicBool,
    /// Trusted session history (prompts, constraints, checkpoints, historical calls — never
    /// untrusted tool outputs) forwarded to the auto-mode reviewer.
    review_history: std::sync::Mutex<Vec<crate::review::ReviewContextItem>>,
}

/// Most retained review history items kept per session; older facts give way first while
/// preserving constraints and the latest user/parent instruction.
const MAX_REVIEW_HISTORY: usize = 64;

/// Most tool calls remembered for permission requests; older ones are forgotten all at once.
const MAX_CALLS: usize = 512;
/// Longest detail kept for an agent tool.
const MAX_DETAIL: usize = 2000;

/// Fills `base` with the fields `update` reported.
fn merge_call(base: &mut ToolCall, update: &ToolCall) {
    if update.title.is_some() {
        base.title.clone_from(&update.title);
    }
    if update.kind.is_some() {
        base.kind.clone_from(&update.kind);
    }
    if update.status.is_some() {
        base.status.clone_from(&update.status);
    }
    if !update.content.is_empty() {
        base.content.clone_from(&update.content);
    }
    if !update.locations.is_empty() {
        base.locations.clone_from(&update.locations);
    }
    if update.raw_input.is_some() {
        base.raw_input.clone_from(&update.raw_input);
    }
}

/// A permission request for a tool of RoveTerm's own MCP server (Codex asks before MCP calls).
/// The call itself goes through the policy inside the tool, so asking here would ask twice.
fn own_tool(call: &ToolCall) -> bool {
    call.raw_input
        .as_ref()
        .and_then(|input| input.get("server_name"))
        .and_then(Value::as_str)
        == Some(crate::mcp::SERVER_NAME)
}

/// The text an agent attached to a tool call (its reason, or the arguments of a tool it calls).
fn call_detail(call: &ToolCall) -> Option<String> {
    let text: Vec<&str> = call
        .content
        .iter()
        .filter_map(|content| match content {
            ToolContent::Text { text } => Some(text.trim()),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect();
    if text.is_empty() {
        return None;
    }
    let mut detail = text.join("\n\n");
    if detail.len() > MAX_DETAIL {
        let mut end = MAX_DETAIL;
        while !detail.is_char_boundary(end) {
            end -= 1;
        }
        detail.truncate(end);
        detail.push('…');
    }
    Some(detail)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn failure(error: HostError) -> ClientError {
    let code = match error {
        HostError::Fs(rove_fs::FsError::NotFound(_)) => acp::code::NOT_FOUND,
        _ => acp::code::INTERNAL,
    };
    ClientError::new(code, error.to_string())
}

/// The command line an agent tool runs, from its raw input (`{"command": "…"}` or
/// `{"command": ["bash", "-lc", "…"]}`).
fn tool_command(raw_input: Option<&Value>) -> Option<String> {
    let command = raw_input?
        .get("command")
        .or_else(|| raw_input?.get("cmd"))?;
    match command {
        Value::String(line) => Some(line.clone()),
        Value::Array(words) => {
            let words: Vec<&str> = words.iter().map(Value::as_str).collect::<Option<_>>()?;
            // `bash -lc "<script>"` runs the script: show (and assess) the script itself.
            if let [shell, flag, script] = words.as_slice() {
                let shell = shell.rsplit('/').next().unwrap_or(shell);
                if matches!(shell, "sh" | "bash" | "zsh" | "dash")
                    && matches!(*flag, "-c" | "-lc" | "-ic" | "-lic")
                {
                    return Some((*script).to_owned());
                }
            }
            Some(
                words
                    .iter()
                    .map(|word| shell_quote(word))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
        _ => None,
    }
}

/// Picks the agent's option for an allow (`allow`) or a refusal, preferring the one-time kinds:
/// remembering is the policy's business, not the agent's.
fn pick(options: &[PermissionOption], allow: bool) -> PermissionOutcome {
    let kinds: &[&str] = if allow {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    kinds
        .iter()
        .find_map(|kind| options.iter().find(|option| option.kind == *kind))
        .map_or(PermissionOutcome::Cancelled, |option| {
            PermissionOutcome::Selected(option.option_id.clone())
        })
}

impl AiSession {
    pub fn new(host: Arc<dyn Host>, settings: SessionSettings, sink: EventSink) -> Self {
        let mut initial_history = Vec::new();
        if !settings.rules.dangerous.is_empty() {
            initial_history.push(crate::review::ReviewContextItem::UserMessage {
                role: crate::review::ReviewSourceRole::Constraint,
                text: format!(
                    "User marked commands containing any of these patterns as dangerous and requiring confirmation: {}",
                    settings.rules.dangerous.join(", ")
                ),
            });
        }
        Self {
            host,
            policy: Mutex::new(Policy::new(settings.mode, settings.rules)),
            limits: settings.limits,
            sink,
            acp_session: std::sync::Mutex::new(None),
            approvals: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            jobs: Mutex::new(HashMap::new()),
            stopping: Mutex::new(()),
            commands: Default::default(),
            terminal: OnceLock::new(),
            notes: OnceLock::new(),
            history: OnceLock::new(),
            memory: OnceLock::new(),
            web_search: std::sync::RwLock::new(None),
            calls: Mutex::new(HashMap::new()),
            replaying: std::sync::atomic::AtomicBool::new(false),
            reviewer: std::sync::RwLock::new(None),
            deferred: std::sync::Mutex::new(Vec::new()),
            read_only_scope: AtomicBool::new(false),
            parent_delegated: AtomicBool::new(false),
            review_history: std::sync::Mutex::new(initial_history),
        }
    }

    /// Marks this session as an in-process sub-agent delegated by the fleet lead so its task
    /// prompts carry `direct-parent-instruction` authority rather than `user-instruction`.
    pub fn set_parent_delegated(&self, delegated: bool) {
        self.parent_delegated.store(delegated, Ordering::Release);
    }

    pub fn is_parent_delegated(&self) -> bool {
        self.parent_delegated.load(Ordering::Acquire)
    }

    fn push_review_item(&self, item: crate::review::ReviewContextItem) {
        let Ok(mut history) = self.review_history.lock() else {
            return;
        };
        history.push(item);
        if history.len() > MAX_REVIEW_HISTORY {
            // Preserve constraints while trimming the oldest non-constraint entries.
            if let Some(pos) = history.iter().position(|entry| {
                !matches!(
                    entry,
                    crate::review::ReviewContextItem::UserMessage {
                        role: crate::review::ReviewSourceRole::Constraint,
                        ..
                    }
                )
            }) {
                history.remove(pos);
            } else {
                history.remove(0);
            }
        }
    }

    /// Records a human user prompt for the auto-mode reviewer and search context.
    pub fn record_user_instruction(&self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.push_review_item(crate::review::ReviewContextItem::UserMessage {
            role: crate::review::ReviewSourceRole::UserInstruction,
            text: crate::review::clip_to(trimmed, crate::review::MAX_HISTORY_ITEM),
        });
    }

    /// Records a delegating fleet-lead prompt for the auto-mode reviewer.
    pub fn record_parent_instruction(&self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.push_review_item(crate::review::ReviewContextItem::UserMessage {
            role: crate::review::ReviewSourceRole::DirectParentInstruction,
            text: crate::review::clip_to(trimmed, crate::review::MAX_HISTORY_ITEM),
        });
    }

    /// Records a compacted conversation summary (`checkpoint`, never instruction authority).
    pub fn record_checkpoint(&self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.push_review_item(crate::review::ReviewContextItem::UserMessage {
            role: crate::review::ReviewSourceRole::Checkpoint,
            text: crate::review::clip_to(trimmed, crate::review::MAX_HISTORY_ITEM),
        });
    }

    /// Records a narrowing session constraint (`constraint`).
    pub fn record_constraint(&self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.push_review_item(crate::review::ReviewContextItem::UserMessage {
            role: crate::review::ReviewSourceRole::Constraint,
            text: crate::review::clip_to(trimmed, crate::review::MAX_HISTORY_ITEM),
        });
    }

    fn record_operation_fact(&self, operation: &Operation) {
        self.push_review_item(crate::review::ReviewContextItem::ToolCall {
            role: crate::review::ReviewSourceRole::Fact,
            operation: crate::review::clip_to(
                &crate::review::describe_operation(operation),
                crate::review::MAX_HISTORY_ITEM,
            ),
        });
    }

    fn review_history_snapshot(&self) -> Vec<crate::review::ReviewContextItem> {
        self.review_history
            .lock()
            .map(|history| history.clone())
            .unwrap_or_default()
    }

    /// Most recent human user instruction recorded in this session, if any.
    pub fn latest_user_instruction(&self) -> Option<String> {
        self.review_history.lock().ok()?.iter().rev().find_map(|item| match item {
            crate::review::ReviewContextItem::UserMessage {
                role: crate::review::ReviewSourceRole::UserInstruction,
                text,
            } => Some(text.clone()),
            _ => None,
        })
    }

    /// Permanently narrows this session to operations assessed as read-only. Changing mode,
    /// remembered grants and reviewers cannot widen the task's authority again.
    pub fn restrict_read_only(&self) {
        if !self.read_only_scope.swap(true, Ordering::AcqRel) {
            self.record_constraint("This task is restricted to read-only inspection; do not allow state-changing actions.");
        }
    }

    fn refused_by_scope(&self, operation: &Operation, assessment: &Assessment) -> bool {
        if !self.read_only_scope.load(Ordering::Acquire) || assessment.risk == risk::Risk::ReadOnly
        {
            return false;
        }
        let request = crate::review::ReviewRequest::new(&self.host.label(), operation, assessment);
        if let Ok(mut deferred) = self.deferred.lock() {
            deferred.push(request.operation);
        }
        true
    }

    /// The operations refused in the unattended mode so far, as text; taken once.
    pub fn take_deferred(&self) -> Vec<String> {
        self.deferred
            .lock()
            .map(|mut deferred| std::mem::take(&mut *deferred))
            .unwrap_or_default()
    }

    /// Lets `reviewer` allow ordinary modifications in the auto mode when it is at least
    /// `threshold` (0–1) sure; `None` asks the user about all of them.
    pub fn set_reviewer(&self, reviewer: Option<(Arc<dyn crate::review::Reviewer>, f64)>) {
        if let Ok(mut slot) = self.reviewer.write() {
            *slot = reviewer;
        }
    }

    /// The reviewer's word on an operation the policy would ask about, when one applies: in the
    /// auto and unattended modes, every non-read-only operation that static rules did not
    /// auto-allow is sent to the reviewer with its static risk annotations. Static rules never
    /// short-circuit the reviewer. `None` when not in an automatic mode or the operation is
    /// read-only.
    async fn review(
        &self,
        operation: &Operation,
        assessment: &Assessment,
        _agent_tool: bool,
    ) -> Result<(), Option<ReviewNote>> {
        let mode = self.policy.lock().await.mode();
        let mode_label = match mode {
            Mode::Auto => "auto",
            Mode::Unattended => "unattended",
            _ => return Err(None),
        };
        if assessment.risk == risk::Risk::ReadOnly {
            // Asked about although read-only: a rule or grant decides, not the judge.
            return Err(None);
        }
        let Some((reviewer, threshold)) = self.reviewer.read().ok().and_then(|slot| slot.clone())
        else {
            return Err(Some(ReviewNote::NoJudge));
        };
        let request = crate::review::ReviewRequest::with_context(
            &self.host.label(),
            mode_label,
            operation,
            assessment,
            self.review_history_snapshot(),
        );
        let verdict = match tokio::time::timeout(crate::review::TIMEOUT, reviewer.review(&request))
            .await
        {
            Ok(Ok(verdict)) => verdict,
            Ok(Err(error)) => {
                tracing::warn!(reviewer = reviewer.name(), %error, "review failed; asking the user");
                return Err(Some(ReviewNote::Failed {
                    reviewer: reviewer.name().to_owned(),
                    reason: Some(crate::review::clip_to(&error, 240)),
                }));
            }
            Err(_) => {
                tracing::warn!(
                    reviewer = reviewer.name(),
                    "review timed out; asking the user"
                );
                return Err(Some(ReviewNote::Failed {
                    reviewer: reviewer.name().to_owned(),
                    reason: Some("timed out".to_owned()),
                }));
            }
        };
        let low_confidence = verdict.allow && verdict.confidence.is_some_and(|c| c < threshold);
        let allowed = verdict.allow && !low_confidence;
        (self.sink)(AiEvent::Reviewed {
            operation: operation.clone(),
            reviewer: reviewer.name().to_owned(),
            allowed,
            confidence: verdict.confidence,
            reason: verdict.reason.clone(),
        });
        if allowed {
            Ok(())
        } else {
            Err(Some(ReviewNote::Declined {
                reviewer: reviewer.name().to_owned(),
                confidence: verdict.confidence,
                low_confidence,
                reason: verdict.reason,
            }))
        }
    }

    /// While `on`, updates from the agent are dropped (it replays an earlier conversation).
    pub fn set_replaying(&self, on: bool) {
        self.replaying.store(on, Ordering::SeqCst);
    }

    /// Lets the agent read the user's terminal through [`AiSession::read_terminal`].
    pub fn set_terminal_source(&self, source: Arc<dyn TerminalSource>) {
        let _ = self.terminal.set(source);
    }

    /// Lets the agent read and update the host's notes.
    pub fn set_notes_source(&self, source: Arc<dyn NotesSource>) {
        let _ = self.notes.set(source);
    }

    /// The host has notes the agent may use (it is a saved host).
    pub fn has_notes(&self) -> bool {
        self.notes.get().is_some()
    }

    /// Lets the agent search earlier audited sessions on this host.
    pub fn set_history_source(&self, source: Arc<dyn HistorySource>) {
        let _ = self.history.set(source);
    }

    pub fn has_history(&self) -> bool {
        self.history.get().is_some()
    }

    /// Lets the agent read and update persistent AI memory.
    pub fn set_memory_source(&self, source: Arc<dyn MemorySource>) {
        let _ = self.memory.set(source);
    }

    pub fn has_memory(&self) -> bool {
        self.memory.get().is_some()
    }

    /// Configures or removes the session's external web search provider and default max results.
    pub fn set_web_search(
        &self,
        provider: Option<(Arc<dyn crate::search::WebSearchProvider>, usize)>,
    ) {
        if let Ok(mut slot) = self.web_search.write() {
            *slot = provider;
        }
    }

    /// Whether an external web search backend is attached to this session.
    pub fn has_web_search(&self) -> bool {
        self.web_search
            .read()
            .ok()
            .is_some_and(|slot| slot.is_some())
    }

    /// Runs an external web search through the session policy and records both query and results
    /// in the audit trail.
    pub async fn web_search(
        &self,
        query: &str,
        max_results: Option<usize>,
    ) -> Result<String, ClientError> {
        let Some((provider, default_max)) = self
            .web_search
            .read()
            .ok()
            .and_then(|slot| slot.clone())
        else {
            return Err(ClientError::invalid("web search is not configured"));
        };
        let query = query.trim();
        if query.is_empty() || query.len() > 500 {
            return Err(ClientError::invalid(
                "search query must be 1–500 bytes",
            ));
        }
        let operation = Operation::WebSearch {
            query: query.to_owned(),
        };
        let execution = self
            .begin(operation, "the user did not allow web search")
            .await?;
        let count = max_results.unwrap_or(default_max).clamp(1, 20);
        let request = crate::search::SearchQuery {
            query: query.to_owned(),
            max_results: count,
            original_question: self.latest_user_instruction(),
        };
        match provider.search(&request).await {
            Ok(results) => {
                let formatted = crate::search::format_results(provider.name(), query, &results);
                execution.finish(Outcome::WebSearch {
                    provider: provider.name().to_owned(),
                    results: results.len(),
                    content: formatted.clone(),
                });
                Ok(formatted)
            }
            Err(error) => {
                let message = error.to_string();
                execution.finish(Outcome::Failed {
                    error: message.clone(),
                });
                Err(ClientError::new(acp::code::INTERNAL, message))
            }
        }
    }

    /// Records a server-side web search executed by the model provider so everything the assistant
    /// saw from the web appears in the live timeline and audit journal.
    pub fn record_native_web_search(&self, search: &crate::llm::NativeWebSearch) {
        let query = if search.query.trim().is_empty() {
            format!("({})", search.provider)
        } else {
            search.query.trim().to_owned()
        };
        let operation = Operation::WebSearch {
            query: query.clone(),
        };
        let assessment = Assessment::new();
        let formatted = crate::search::format_results(&search.provider, &query, &search.results);
        self.record_operation_fact(&operation);
        self.report(
            operation,
            assessment,
            false,
            Outcome::WebSearch {
                provider: search.provider.clone(),
                results: search.results.len(),
                content: formatted,
            },
        );
    }

    /// The host's notes, recorded like any other read.
    pub async fn read_notes(&self) -> Result<String, ClientError> {
        let source = self
            .notes
            .get()
            .ok_or_else(|| ClientError::invalid("this host keeps no notes"))?;
        let operation = Operation::ReadNotes;
        let execution = self
            .begin(operation, "the user did not allow reading the notes")
            .await?;
        match source.read().await {
            Ok(text) => {
                let outcome = Outcome::Read {
                    content: text.clone(),
                    bytes: text.len(),
                    sha256: sha256(text.as_bytes()),
                    truncated: false,
                };
                execution.finish(outcome);
                Ok(text)
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.clone(),
                });
                Err(ClientError::new(acp::code::INTERNAL, error))
            }
        }
    }

    /// Replaces the host's notes after the policy allows it.
    pub async fn update_notes(&self, text: &str) -> Result<(), ClientError> {
        let source = self
            .notes
            .get()
            .ok_or_else(|| ClientError::invalid("this host keeps no notes"))?;
        let previous = source.read().await.unwrap_or_default();
        let operation = Operation::UpdateNotes {
            diff: crate::edit::diff(&previous, text),
        };
        let execution = self
            .begin(operation, "the user did not allow changing the notes")
            .await?;
        match source.write(text).await {
            Ok(()) => {
                let outcome = Outcome::Written {
                    content: text.to_owned(),
                    bytes: text.len(),
                    sha256: sha256(text.as_bytes()),
                    previous_sha256: Some(sha256(previous.as_bytes())),
                    lines_before: previous.lines().count(),
                    lines_after: text.lines().count(),
                };
                execution.finish(outcome);
                Ok(())
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.clone(),
                });
                Err(ClientError::invalid(error))
            }
        }
    }

    /// Reads audited historical operations from earlier sessions on this host.
    pub async fn read_history(
        &self,
        query: Option<&str>,
        limit: usize,
    ) -> Result<String, ClientError> {
        let source = self
            .history
            .get()
            .ok_or_else(|| ClientError::invalid("operation history is unavailable"))?;
        let cleaned = query.map(str::trim).filter(|q| !q.is_empty());
        let operation = Operation::ReadHistory {
            query: cleaned.map(str::to_owned),
        };
        let execution = self
            .begin(operation, "the user did not allow reading operation history")
            .await?;
        match source.recent_history(cleaned, limit.clamp(1, 20)).await {
            Ok(text) => {
                let outcome = Outcome::Read {
                    content: text.clone(),
                    bytes: text.len(),
                    sha256: sha256(text.as_bytes()),
                    truncated: false,
                };
                execution.finish(outcome);
                Ok(text)
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.clone(),
                });
                Err(ClientError::new(acp::code::INTERNAL, error))
            }
        }
    }

    /// Reads persistent AI memory for `scope` (`"host"` or `"global"`).
    pub async fn read_memory(&self, scope: &str) -> Result<String, ClientError> {
        let source = self
            .memory
            .get()
            .ok_or_else(|| ClientError::invalid("AI memory is unavailable"))?;
        if !matches!(scope, "host" | "global") {
            return Err(ClientError::invalid(
                "memory scope must be \"host\" or \"global\"",
            ));
        }
        let operation = Operation::ReadMemory {
            scope: scope.to_owned(),
        };
        let execution = self
            .begin(operation, "the user did not allow reading AI memory")
            .await?;
        match source.read(scope).await {
            Ok(text) => {
                let outcome = Outcome::Read {
                    content: text.clone(),
                    bytes: text.len(),
                    sha256: sha256(text.as_bytes()),
                    truncated: false,
                };
                execution.finish(outcome);
                Ok(text)
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.clone(),
                });
                Err(ClientError::new(acp::code::INTERNAL, error))
            }
        }
    }

    /// Replaces persistent AI memory for `scope` (`"host"` or `"global"`), refusing writes in
    /// read-only restricted (unattended read-only) sessions.
    pub async fn save_memory(&self, scope: &str, text: &str) -> Result<(), ClientError> {
        let source = self
            .memory
            .get()
            .ok_or_else(|| ClientError::invalid("AI memory is unavailable"))?;
        if !matches!(scope, "host" | "global") {
            return Err(ClientError::invalid(
                "memory scope must be \"host\" or \"global\"",
            ));
        }
        if self.read_only_scope.load(Ordering::Acquire) {
            return Err(ClientError::new(
                acp::code::INTERNAL,
                "refused: this session is restricted to read-only operations",
            ));
        }
        let previous = source.read(scope).await.unwrap_or_default();
        let operation = Operation::SaveMemory {
            scope: scope.to_owned(),
            diff: crate::edit::diff(&previous, text),
        };
        let execution = self
            .begin(operation, "the user did not allow saving AI memory")
            .await?;
        match source.write(scope, text).await {
            Ok(()) => {
                let outcome = Outcome::Written {
                    content: text.to_owned(),
                    bytes: text.len(),
                    sha256: sha256(text.as_bytes()),
                    previous_sha256: Some(sha256(previous.as_bytes())),
                    lines_before: previous.lines().count(),
                    lines_after: text.lines().count(),
                };
                execution.finish(outcome);
                Ok(())
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.clone(),
                });
                Err(ClientError::invalid(error))
            }
        }
    }

    /// The last `lines` lines of the user's terminal on the host, after the policy allows it.
    pub async fn read_terminal(&self, lines: usize) -> Result<String, ClientError> {
        let operation = Operation::ReadTerminal;
        let execution = self
            .begin(operation, "the user did not allow reading the terminal")
            .await?;
        let text = match self.terminal.get() {
            Some(source) => source.recent(lines).await,
            None => None,
        };
        let Some(text) = text else {
            execution.finish(Outcome::Failed {
                error: "no terminal is open".into(),
            });
            return Err(ClientError::new(
                acp::code::NOT_FOUND,
                "no terminal of this host is open",
            ));
        };
        let outcome = Outcome::Read {
            content: text.clone(),
            bytes: text.len(),
            sha256: sha256(text.as_bytes()),
            truncated: false,
        };
        execution.finish(outcome);
        Ok(text)
    }

    pub fn host(&self) -> &Arc<dyn Host> {
        &self.host
    }

    /// Reports `event` to the session's sink, for backends that stream on their own (the built-in
    /// assistant).
    pub fn emit(&self, event: AiEvent) {
        (self.sink)(event);
    }

    /// Binds the session to the agent's session id.
    /// Binds the agent's session id; a later bind replaces it (a failed `session/load` falls
    /// back to a new session).
    pub fn bind(&self, acp_session: &str) {
        if let Ok(mut slot) = self.acp_session.lock() {
            *slot = Some(acp_session.to_owned());
        }
    }

    /// Forgets the bound session id until the next [`AiSession::bind`].
    pub fn unbind(&self) {
        if let Ok(mut slot) = self.acp_session.lock() {
            *slot = None;
        }
    }

    /// The approval mode now.
    pub async fn mode(&self) -> Mode {
        self.policy.lock().await.mode()
    }

    /// Changes the approval mode, for the operations asked about from now on.
    pub async fn set_mode(&self, mode: Mode) {
        self.policy.lock().await.set_mode(mode);
    }

    /// Answers approval `request_id`; returns whether it was waiting.
    pub async fn answer(&self, request_id: u64, answer: Answer) -> bool {
        match self.approvals.lock().await.remove(&request_id) {
            Some(waiter) => waiter.send(answer).is_ok(),
            None => false,
        }
    }

    /// Withdraws every waiting approval as refused, when the turn is cancelled.
    pub async fn withdraw_approvals(&self) {
        for (request_id, _) in self.approvals.lock().await.drain() {
            (self.sink)(AiEvent::Approved {
                request_id,
                answer: None,
            });
        }
    }

    /// Ends every command still running.
    pub async fn stop_jobs(&self) {
        let _stopping = self.stopping.lock().await;
        let (cancel, tasks) =
            std::mem::take(&mut *self.commands.lock().unwrap_or_else(|e| e.into_inner()));
        cancel.cancel();
        tasks.close();
        for (_, job) in self.jobs.lock().await.drain() {
            job.cancel.cancel();
            let _ = job.task.await;
        }
        tasks.wait().await;
    }

    fn check_session(&self, session_id: &str) -> Result<(), ClientError> {
        let own = self.acp_session.lock().ok().and_then(|slot| slot.clone());
        match own {
            Some(own) if own != session_id => Err(ClientError::new(
                acp::code::INVALID_PARAMS,
                "unknown session",
            )),
            _ => Ok(()),
        }
    }

    /// Decides on `operation` and, when asked, waits for the user. Returns whether it may run and
    /// whether the user approved it.
    async fn authorize(
        &self,
        operation: &Operation,
        assessment: &Assessment,
        agent_tool: bool,
    ) -> (bool, bool) {
        if self.refused_by_scope(operation, assessment) {
            return (false, false);
        }
        let decision = self.policy.lock().await.decide(operation, assessment);
        let rememberable = match decision {
            Decision::Allow => {
                let allowed = !self.refused_by_scope(operation, assessment);
                if allowed {
                    self.record_operation_fact(operation);
                }
                return (allowed, false);
            }
            Decision::Ask { rememberable } => rememberable,
        };
        let review = match self.review(operation, assessment, agent_tool).await {
            Ok(()) => {
                let allowed = !self.refused_by_scope(operation, assessment);
                if allowed {
                    self.record_operation_fact(operation);
                }
                return (allowed, false);
            }
            Err(note) => note,
        };
        // Nobody answers: refused, and noted for the user.
        if self.policy.lock().await.mode() == Mode::Unattended {
            let request =
                crate::review::ReviewRequest::new(&self.host.label(), operation, assessment);
            if let Ok(mut deferred) = self.deferred.lock() {
                deferred.push(request.operation);
            }
            return (false, false);
        }
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.approvals.lock().await.insert(request_id, sender);
        (self.sink)(AiEvent::Approval {
            request_id,
            operation: operation.clone(),
            assessment: assessment.clone(),
            rememberable,
            agent_tool,
            review,
        });
        let Ok(answer) = receiver.await else {
            return (false, false);
        };
        // "Allow for this session" where it was not offered counts as once.
        let answer = if answer == Answer::AllowSession && !rememberable {
            Answer::AllowOnce
        } else {
            answer
        };
        (self.sink)(AiEvent::Approved {
            request_id,
            answer: Some(answer),
        });
        let allowed = self
            .policy
            .lock()
            .await
            .answer(operation, assessment, answer);
        let allowed = allowed && !self.refused_by_scope(operation, assessment);
        if allowed {
            self.record_operation_fact(operation);
        }
        (allowed, allowed)
    }

    async fn begin(&self, operation: Operation, denial: &str) -> Result<Execution, ClientError> {
        let assessment = self.assess(&operation).await;
        let (allowed, approved) = self.authorize(&operation, &assessment, false).await;
        if !allowed {
            self.report(operation, assessment, approved, Outcome::Denied);
            return Err(ClientError::denied(denial));
        }
        let operation_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        (self.sink)(AiEvent::Executing {
            operation_id,
            operation: operation.clone(),
            assessment: assessment.clone(),
            approved,
        });
        Ok(Execution {
            sink: self.sink.clone(),
            operation_id,
            approved,
            pending: Some((operation, assessment)),
        })
    }

    fn report(
        &self,
        operation: Operation,
        assessment: Assessment,
        approved: bool,
        outcome: Outcome,
    ) {
        (self.sink)(AiEvent::Executed {
            operation_id: None,
            operation,
            assessment,
            approved,
            outcome,
        });
    }

    async fn assess(&self, operation: &Operation) -> Assessment {
        operation.assess(self.policy.lock().await.rules())
    }

    /// Runs `command` on the host after the policy allows it.
    pub async fn run_command(
        &self,
        command: &str,
        cwd: Option<&str>,
        limits: Option<Limits>,
    ) -> Result<CommandOutput, ClientError> {
        let operation = Operation::Command {
            command: command.to_owned(),
        };
        let execution = self
            .begin(operation, "the user did not allow this command")
            .await?;
        let host = self.host.clone();
        let command = command.to_owned();
        let cwd = cwd.map(str::to_owned);
        let limits = limits.unwrap_or(self.limits);
        let (worker, guard) = {
            let commands = self.commands.lock().unwrap_or_else(|e| e.into_inner());
            let cancel = commands.0.child_token();
            let guard = cancel.clone().drop_guard();
            let worker = commands.1.spawn(async move {
                let result = host
                    .run_cancellable(&command, cwd.as_deref(), &limits, cancel)
                    .await;
                let outcome = match &result {
                    Ok(output) => Outcome::Command {
                        output: output.clone(),
                    },
                    Err(error) => Outcome::Failed {
                        error: error.to_string(),
                    },
                };
                execution.finish(outcome);
                result
            });
            (worker, guard)
        };
        let result = worker
            .await
            .map_err(|e| ClientError::invalid(e.to_string()))?;
        guard.disarm();
        result.map_err(failure)
    }

    /// Reads a text file on the host after the policy allows it.
    pub async fn read_file(&self, path: &str) -> Result<host::FileText, ClientError> {
        self.read_lines(path, 0, usize::MAX).await
    }

    pub async fn read_lines(
        &self,
        path: &str,
        skip: usize,
        take: usize,
    ) -> Result<host::FileText, ClientError> {
        let operation = Operation::ReadFile {
            path: path.to_owned(),
        };
        let execution = self
            .begin(operation, "the user did not allow reading this file")
            .await?;
        match host::read_text(self.host.as_ref(), path, &self.limits).await {
            Ok(mut text) => {
                if skip != 0 || take != usize::MAX {
                    text.content = text
                        .content
                        .split_inclusive('\n')
                        .skip(skip)
                        .take(take)
                        .collect();
                }
                let outcome = Outcome::Read {
                    content: text.content.clone(),
                    bytes: text.content.len(),
                    sha256: sha256(text.content.as_bytes()),
                    truncated: text.truncated,
                };
                execution.finish(outcome);
                Ok(text)
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.to_string(),
                });
                Err(failure(error))
            }
        }
    }

    async fn write_snapshot(&self, path: &str) -> Result<Option<host::FileText>, ClientError> {
        match host::read_text(self.host.as_ref(), path, &self.limits).await {
            Ok(text) if !text.truncated => Ok(Some(text)),
            Ok(_) => Err(failure(HostError::TooLarge(
                path.to_owned(),
                self.limits.file,
            ))),
            Err(HostError::Fs(rove_fs::FsError::NotFound(_))) => Ok(None),
            Err(error) => Err(failure(error)),
        }
    }

    /// Writes a text file on the host after the policy allows it.
    pub async fn write_file(&self, path: &str, content: &str) -> Result<(), ClientError> {
        let operation = Operation::WriteFile {
            path: path.to_owned(),
        };
        // The contents the approval is about (none when the file does not exist yet).
        let previous = self.write_snapshot(path).await?;
        let execution = self
            .begin(operation, "the user did not allow writing this file")
            .await?;
        // Changed by someone else while the approval waited: their change is not overwritten.
        let now = match self.write_snapshot(path).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.message.clone(),
                });
                return Err(error);
            }
        };
        if now.as_ref().map(|text| &text.content) != previous.as_ref().map(|text| &text.content) {
            execution.finish(Outcome::Failed {
                error: CHANGED_WHILE_WAITING.into(),
            });
            return Err(ClientError::invalid(CHANGED_WHILE_WAITING));
        }
        match host::write_text(self.host.as_ref(), path, content, &self.limits).await {
            Ok(()) => {
                let outcome = Outcome::Written {
                    content: content.to_owned(),
                    bytes: content.len(),
                    sha256: sha256(content.as_bytes()),
                    previous_sha256: previous
                        .as_ref()
                        .map(|text| sha256(text.content.as_bytes())),
                    lines_before: previous
                        .as_ref()
                        .map_or(0, |text| text.content.lines().count()),
                    lines_after: content.lines().count(),
                };
                execution.finish(outcome);
                Ok(())
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.to_string(),
                });
                Err(failure(error))
            }
        }
    }

    /// Replaces `old` with `new` in a text file on the host after the policy allows it: `old`
    /// must occur exactly once, or at least once with `replace_all`. The approval shows the
    /// change. Returns how many places changed.
    pub async fn edit_file(
        &self,
        path: &str,
        old: &str,
        new: &str,
        replace_all: bool,
    ) -> Result<usize, ClientError> {
        let current = host::read_text(self.host.as_ref(), path, &self.limits)
            .await
            .map_err(failure)?;
        if current.truncated {
            return Err(ClientError::invalid(
                "the file is too large to edit; write it whole instead",
            ));
        }
        let (content, count) = crate::edit::replace(&current.content, old, new, replace_all)
            .map_err(ClientError::invalid)?;
        let operation = Operation::EditFile {
            path: path.to_owned(),
            diff: crate::edit::diff(old, new),
        };
        let execution = self
            .begin(operation, "the user did not allow editing this file")
            .await?;
        // Changed while the approval waited: the approved replacement is made on the file as it
        // is now, when it still applies the same way; otherwise nothing is written.
        let fresh = host::read_text(self.host.as_ref(), path, &self.limits)
            .await
            .ok()
            .filter(|fresh| !fresh.truncated);
        let redone = match fresh {
            Some(fresh) if fresh.content == current.content => Some((content, current)),
            Some(fresh) => crate::edit::replace(&fresh.content, old, new, replace_all)
                .ok()
                .filter(|(_, again)| *again == count)
                .map(|(redone, _)| (redone, fresh)),
            None => None,
        };
        let Some((content, current)) = redone else {
            execution.finish(Outcome::Failed {
                error: CHANGED_WHILE_WAITING.into(),
            });
            return Err(ClientError::invalid(CHANGED_WHILE_WAITING));
        };
        match host::write_text(self.host.as_ref(), path, &content, &self.limits).await {
            Ok(()) => {
                let outcome = Outcome::Written {
                    content: content.to_owned(),
                    bytes: content.len(),
                    sha256: sha256(content.as_bytes()),
                    previous_sha256: Some(sha256(current.content.as_bytes())),
                    lines_before: current.content.lines().count(),
                    lines_after: content.lines().count(),
                };
                execution.finish(outcome);
                Ok(count)
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.to_string(),
                });
                Err(failure(error))
            }
        }
    }

    /// Lists a directory on the host after the policy allows it.
    pub async fn list_dir(&self, path: &str) -> Result<(Vec<Entry>, bool), ClientError> {
        let operation = Operation::ListDir {
            path: path.to_owned(),
        };
        let execution = self
            .begin(operation, "the user did not allow listing this directory")
            .await?;
        match host::list_dir(self.host.as_ref(), path, &self.limits).await {
            Ok((entries, more)) => {
                execution.finish(Outcome::Listed {
                    entries: entries.len(),
                });
                Ok((entries, more))
            }
            Err(error) => {
                execution.finish(Outcome::Failed {
                    error: error.to_string(),
                });
                Err(failure(error))
            }
        }
    }
}

#[async_trait]
impl Client for AiSession {
    async fn session_update(&self, session_id: &str, update: SessionUpdate) {
        if self.check_session(session_id).is_err() || self.replaying.load(Ordering::SeqCst) {
            return;
        }
        if let SessionUpdate::ToolCall { call, .. } = &update {
            let mut calls = self.calls.lock().await;
            if calls.len() >= MAX_CALLS && !calls.contains_key(&call.id) {
                calls.clear();
            }
            merge_call(calls.entry(call.id.clone()).or_default(), call);
        }
        (self.sink)(AiEvent::Update { update });
    }

    async fn request_permission(
        &self,
        session_id: &str,
        call: ToolCall,
        options: Vec<PermissionOption>,
    ) -> PermissionOutcome {
        if self.check_session(session_id).is_err() {
            return PermissionOutcome::Cancelled;
        }
        let call = {
            let mut calls = self.calls.lock().await;
            let known = calls.entry(call.id.clone()).or_default();
            merge_call(known, &call);
            known.id.clone_from(&call.id);
            known.clone()
        };
        if own_tool(&call) {
            return pick(&options, true);
        }
        let kind: ToolKind = call
            .kind
            .as_deref()
            .and_then(|kind| serde_json::from_value(Value::String(kind.to_owned())).ok())
            .unwrap_or(ToolKind::Other);
        let operation = Operation::AgentTool {
            kind,
            title: call.title.clone().unwrap_or_default(),
            command: tool_command(call.raw_input.as_ref()),
            path: call.locations.first().cloned(),
            detail: call_detail(&call),
        };
        let mut assessment = self.assess(&operation).await;
        // Files the tool changes count as writes.
        if matches!(kind, ToolKind::Edit | ToolKind::Delete | ToolKind::Move) {
            for path in &call.locations {
                assessment.merge(risk::assess_write(path));
            }
        }
        let (allowed, approved) = self.authorize(&operation, &assessment, true).await;
        let outcome = if allowed {
            Outcome::AgentTool
        } else {
            Outcome::Denied
        };
        self.report(operation, assessment, approved, outcome);
        pick(&options, allowed)
    }

    async fn read_text_file(
        &self,
        session_id: &str,
        path: &str,
        line: Option<u32>,
        limit: Option<u32>,
    ) -> Result<String, ClientError> {
        self.check_session(session_id)?;
        let skip = line.map_or(0, |line| line.saturating_sub(1) as usize);
        let take = limit.map_or(usize::MAX, |limit| limit as usize);
        Ok(self.read_lines(path, skip, take).await?.content)
    }

    async fn write_text_file(
        &self,
        session_id: &str,
        path: &str,
        content: &str,
    ) -> Result<(), ClientError> {
        self.check_session(session_id)?;
        self.write_file(path, content).await
    }

    async fn create_terminal(
        &self,
        session_id: &str,
        command: &str,
        args: &[String],
        env: &[(String, String)],
        cwd: Option<&str>,
        output_limit: Option<usize>,
    ) -> Result<String, ClientError> {
        self.check_session(session_id)?;
        // One shell line: assignments, then the program and its quoted arguments. A command
        // without arguments may itself be a whole line.
        let mut line: Vec<String> = env
            .iter()
            .map(|(name, value)| format!("{name}={}", shell_quote(value)))
            .collect();
        line.push(if args.is_empty() {
            command.to_owned()
        } else {
            shell_quote(command)
        });
        line.extend(args.iter().map(|arg| shell_quote(arg)));
        let line = line.join(" ");
        let operation = Operation::Command {
            command: line.clone(),
        };
        let execution = self
            .begin(operation, "the user did not allow this command")
            .await?;
        let limits = Limits {
            output: output_limit.map_or(self.limits.output, |limit| limit.min(self.limits.output)),
            ..self.limits
        };
        let id = format!("term-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (sender, done) = watch::channel(None);
        let host = self.host.clone();
        let cwd = cwd.map(str::to_owned);
        let cancel = tokio_util::sync::CancellationToken::new();
        let token = cancel.clone();
        let task = tokio::spawn(async move {
            let result = host
                .run_cancellable(&line, cwd.as_deref(), &limits, token)
                .await;
            let outcome = match &result {
                Ok(output) => Outcome::Command {
                    output: output.clone(),
                },
                Err(error) => Outcome::Failed {
                    error: error.to_string(),
                },
            };
            execution.finish(outcome);
            let _ = sender.send(Some(result.map_err(|error| error.to_string())));
        });
        self.jobs
            .lock()
            .await
            .insert(id.clone(), Job { done, task, cancel });
        Ok(id)
    }

    async fn terminal_output(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Result<TerminalState, ClientError> {
        self.check_session(session_id)?;
        let jobs = self.jobs.lock().await;
        let job = jobs
            .get(terminal_id)
            .ok_or_else(|| ClientError::new(acp::code::INVALID_PARAMS, "unknown terminal"))?;
        let state = match &*job.done.borrow() {
            None if job.task.is_finished() => TerminalState {
                exit: Some(None),
                ..TerminalState::default()
            },
            None => TerminalState::default(),
            Some(Ok(output)) => TerminalState {
                output: format!("{}{}", output.stdout, output.stderr),
                truncated: output.truncated,
                exit: Some(output.exit_code.and_then(|code| u32::try_from(code).ok())),
            },
            Some(Err(error)) => TerminalState {
                output: error.clone(),
                truncated: false,
                exit: Some(None),
            },
        };
        Ok(state)
    }

    async fn wait_for_terminal_exit(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Result<Option<u32>, ClientError> {
        self.check_session(session_id)?;
        let mut done = {
            let jobs = self.jobs.lock().await;
            jobs.get(terminal_id)
                .ok_or_else(|| ClientError::new(acp::code::INVALID_PARAMS, "unknown terminal"))?
                .done
                .clone()
        };
        // A killed job never sends; its sender is dropped and waiting ends.
        let result = done
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|value| value.clone());
        Ok(match result {
            Some(Ok(output)) => output.exit_code.and_then(|code| u32::try_from(code).ok()),
            _ => None,
        })
    }

    async fn kill_terminal(&self, session_id: &str, terminal_id: &str) -> Result<(), ClientError> {
        self.check_session(session_id)?;
        if let Some(job) = self.jobs.lock().await.get(terminal_id) {
            job.cancel.cancel();
        }
        Ok(())
    }

    async fn release_terminal(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Result<(), ClientError> {
        self.check_session(session_id)?;
        if let Some(job) = self.jobs.lock().await.remove(terminal_id) {
            job.cancel.cancel();
            let _ = job.task.await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{ReviewRequest, Reviewer, Verdict};
    use serde_json::json;

    struct RecordingReviewer {
        requests: tokio::sync::mpsc::UnboundedSender<ReviewRequest>,
        allow: bool,
    }

    #[async_trait]
    impl Reviewer for RecordingReviewer {
        fn name(&self) -> &'static str {
            "test"
        }

        async fn review(&self, request: &ReviewRequest) -> Result<Verdict, String> {
            self.requests.send(request.clone()).unwrap();
            Ok(Verdict {
                allow: self.allow,
                confidence: if self.allow { Some(1.0) } else { Some(0.4) },
                risk: None,
                reason: None,
            })
        }
    }

    #[tokio::test]
    async fn automatic_modes_send_all_non_readonly_commands_to_reviewer() {
        for mode in [Mode::Auto, Mode::Unattended] {
            let (events, mut emitted) = tokio::sync::mpsc::unbounded_channel();
            let session = AiSession::new(
                Arc::new(host::LocalHost),
                SessionSettings {
                    mode,
                    ..SessionSettings::default()
                },
                Arc::new(move |event| events.send(event).unwrap()),
            );
            let (requests, mut reviewed) = tokio::sync::mpsc::unbounded_channel();
            session.set_reviewer(Some((
                Arc::new(RecordingReviewer {
                    requests: requests.clone(),
                    allow: true,
                }),
                0.9,
            )));
            for (command, expected_reasons) in [
                (
                    r#"id -un; hostname; . /etc/os-release && printf 'OS=%s VERSION=%s CODENAME=%s\n' "$NAME" "$VERSION_ID" "$VERSION_CODENAME""#,
                    vec!["opaque", "script: ."],
                ),
                (
                    r#"apt-get update && update_status=$?; printf 'exit=%s\n' "$update_status""#,
                    vec!["package: apt-get"],
                ),
                (r#"echo hi > "$OUT""#, vec!["dynamic_target"]),
                ("python3 -c 'print(1)'", vec!["script: python3"]),
                (r#"python3 -c "print('$HOME')""#, vec!["script: python3"]),
                (
                    "python3 - <<'PY'\nimport json\nprint(json.dumps({'ok': True}))\nPY",
                    vec!["script: python3"],
                ),
                ("sed --in-place 's/a/b/' config.yml", vec!["write_file: sed"]),
                ("awk --lint '{print $1}' app.log", vec!["modify: awk"]),
                ("bash deploy.sh", vec!["opaque", "script: bash"]),
                ("$CMD", vec!["opaque", "unknown_program"]),
                ("cat ~/.ssh/id_rsa", vec!["read_secret: ~/.ssh/id_rsa"]),
                ("rm -rf /", vec!["risk: dangerous", "recursive_delete: /"]),
            ] {
                let operation = Operation::Command {
                    command: command.into(),
                };
                let assessed = session.assess(&operation).await;
                let allowed = tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    session.authorize(&operation, &assessed, false),
                )
                .await
                .unwrap();
                assert_eq!(allowed, (true, false), "{mode:?}: {command}");
                let request = reviewed.try_recv().unwrap();
                assert_eq!(
                    request.operation,
                    format!("run the shell command: {command}")
                );
                for reason in expected_reasons {
                    assert!(
                        request.reasons.iter().any(|actual| actual == reason),
                        "{command}: missing {reason} in {:?}",
                        request.reasons
                    );
                }
                assert!(matches!(
                    emitted.try_recv().unwrap(),
                    AiEvent::Reviewed { allowed: true, .. }
                ));
            }

            // When the reviewer declines, Auto asks the user (non-rememberable for opaque/dangerous)
            // and Unattended refuses and records the operation in deferred.
            session.set_reviewer(Some((
                Arc::new(RecordingReviewer {
                    requests,
                    allow: false,
                }),
                0.9,
            )));
            for command in ["bash deploy.sh", "rm -rf /"] {
                let operation = Operation::Command {
                    command: command.into(),
                };
                let assessed = session.assess(&operation).await;
                let authorization = session.authorize(&operation, &assessed, false);
                let allowed = if mode == Mode::Auto {
                    let respond = async {
                        let first = emitted.recv().await.unwrap();
                        assert!(matches!(first, AiEvent::Reviewed { allowed: false, .. }));
                        let event = emitted.recv().await.unwrap();
                        let AiEvent::Approval {
                            request_id,
                            rememberable: false,
                            review: Some(ReviewNote::Declined { .. }),
                            ..
                        } = event
                        else {
                            panic!("expected declined approval, got {event:?}");
                        };
                        assert!(session.answer(request_id, Answer::Deny).await);
                    };
                    let (allowed, ()) =
                        tokio::time::timeout(std::time::Duration::from_secs(1), async {
                            tokio::join!(authorization, respond)
                        })
                        .await
                        .unwrap();
                    assert!(matches!(
                        emitted.try_recv().unwrap(),
                        AiEvent::Approved { .. }
                    ));
                    allowed
                } else {
                    let allowed = authorization.await;
                    assert!(matches!(
                        emitted.try_recv().unwrap(),
                        AiEvent::Reviewed { allowed: false, .. }
                    ));
                    assert_eq!(
                        session.take_deferred(),
                        [format!("run the shell command: {command}")]
                    );
                    allowed
                };
                assert_eq!(allowed, (false, false), "{mode:?}: {command}");
                let request = reviewed.try_recv().unwrap();
                assert_eq!(
                    request.operation,
                    format!("run the shell command: {command}")
                );
            }
        }
    }

    #[test]
    fn reads_tool_commands() {
        assert_eq!(
            tool_command(Some(&json!({ "command": "ls -la" }))),
            Some("ls -la".into())
        );
        assert_eq!(
            tool_command(Some(
                &json!({ "command": ["/bin/bash", "-lc", "rm -rf /"] })
            )),
            Some("rm -rf /".into())
        );
        // Other argument lists keep each word quoted.
        assert_eq!(
            tool_command(Some(&json!({ "command": ["python3", "-c", "print(1)"] }))),
            Some("'python3' '-c' 'print(1)'".into())
        );
        assert_eq!(tool_command(Some(&json!({ "path": "/a" }))), None);
    }

    #[test]
    fn prefers_one_time_options() {
        let options = vec![
            PermissionOption {
                option_id: "always".into(),
                name: "Always".into(),
                kind: "allow_always".into(),
            },
            PermissionOption {
                option_id: "once".into(),
                name: "Once".into(),
                kind: "allow_once".into(),
            },
            PermissionOption {
                option_id: "no".into(),
                name: "No".into(),
                kind: "reject_once".into(),
            },
        ];
        assert_eq!(
            pick(&options, true),
            PermissionOutcome::Selected("once".into())
        );
        assert_eq!(
            pick(&options, false),
            PermissionOutcome::Selected("no".into())
        );
        assert_eq!(pick(&[], true), PermissionOutcome::Cancelled);
    }
}
