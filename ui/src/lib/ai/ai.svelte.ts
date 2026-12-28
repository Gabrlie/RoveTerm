// AI chats, one per host context (this machine, a saved host, a quick-connect address). A chat
// keeps the conversation while the panel is closed.
import {
  aiAnswer,
  aiCancel,
  aiDelete,
  aiEnqueue,
  aiQueuePromote,
  aiQueueRemove,
  aiQueueUpdate,
  aiRecords,
  aiPrompt,
  aiSetMode,
  aiStart,
  aiAgents,
  aiStop,
  aiRename,
  aiSetOption,
  aiSelectModel,
  onAiExternal,
  onAiSubtask,
  onAiReport,
  onAiTurn,
  onAiUpdate,
  onAiAuditChanged,
  type AiSessionSummary,
  type AiRecord,
  type ContextBreakdown,
  type DeliveryMode,
  type QueuedPrompt,
  type SessionStats,
  type ExternalEvent,
  type SubtaskEvent,
  type SubtaskEndState,
  type ReportEvent,
  type AgentCommand,
  type ConfigOption,
  type RequestStats,
  type AiAnswer,
  type AiContext,
  type AiEvent,
  type AiMode,
  type AiOperation,
  type AiOutcome,
  type AgentList,
  type Assessment,
  type PlanEntry,
  type SessionId,
  type ToolCall,
} from '../ipc';
import { errorText, t, type MessageKey } from '../i18n';
import { addCache, type CacheTotals } from './quota';
import { approvalFor, connectionProblem, itemsFromRecords, pendingOperationFor, titleOf, waitingApproval, type ChatItem } from './chatview';
import { ops } from '../ops/ops.svelte';
import { prefs } from '../settings/prefs.svelte';
import { canSendPrompt, requestForSend, type PromptRequest } from './requests';
import { canChangeTerminal } from './composer';
import { firstWaitingChat, purgeSubagents, startSubagent, waitingCount, type SubagentSelection } from './subagent';

export type { ChatItem } from './chatview';

/** Stable key of a context, to find its chat. */
export function contextKey(context: AiContext): string {
  switch (context.kind) {
    case 'local':
      return 'local';
    case 'host':
      return `host:${context.host_id}`;
    case 'quick':
      return `quick:${context.address}`;
    case 'fleet':
      return 'fleet';
  }
}

export class Chat {
  private request: PromptRequest | null = null;
  /** The backend session, once started. */
  id = $state<string | null>(null);
  /** The agent answering (`builtin:<id>` or `acp:<id>`); the default when not chosen. */
  agent = $state<string | null>(null);
  host = $state('');
  /** The agent's name as it introduced itself. */
  agentName = $state<string | null>(null);
  items = $state<ChatItem[]>([]);
  plan = $state<PlanEntry[]>([]);
  /** Pending steering and follow-up prompts waiting in the backend inbox. */
  queue = $state<QueuedPrompt[]>([]);
  private lastTerminal: SessionId | null = null;
  private launching = $state(false);
  private preparing = $state(false);
  private stopping = $state(false);
  private preparation: Promise<void> | null = null;
  private stopTask: Promise<void> | null = null;
  private prepareTerminal: SessionId | null = null;
  /** Last agent attempted automatically for this chat. */
  prestartedAgent = $state<string | null>(null);
  prepareErrorAt = $state<number | null>(null);
  /** A turn is running. */
  busy = $state(false);
  waking = $state(false);
  private prompting = false;
  mode = $state<AiMode>('ask_by_risk');
  /** Let the agent read the user's terminal on the host (decided when the agent starts). */
  attachTerminal = $state(true);
  /** The title the user gave; otherwise the first question names the chat. */
  title = $state<string | null>(null);
  private pendingTitle = false;
  private unlistedSession = false;
  /** How much of the model's context the conversation fills, as the agent last reported it. */
  usage = $state<{ used: number; size: number } | null>(null);
  /** Resolved context window of the active model in tokens, when known by the backend. */
  contextWindow = $state<number | null>(null);
  /** Latest request breakdown across system prompt, tools, and conversation messages. */
  contextBreakdown = $state<ContextBreakdown | null>(null);
  /** Cumulative token and timing stats over this conversation. */
  sessionStats = $state<SessionStats | null>(null);
  /** The built-in assistant's last request. */
  stats = $state<RequestStats | null>(null);
  /** Input and cached tokens of this conversation's requests that reported their cache. */
  cache = $state<CacheTotals>({ input: 0, cached: 0 });
  /** Settings of the running agent the user can change (model, reasoning effort). */
  options = $state<ConfigOption[]>([]);
  /** The reviewer that let the next operation run, until it is reported. */
  private reviewed: { operation: string; reviewer: string } | null = null;
  /** The agent's slash commands, as it last listed them. */
  commands = $state<AgentCommand[]>([]);
  /** Settings chosen before the agent started, applied once it has. */
  wanted = $state<Record<string, string>>({});
  /** An earlier session this chat continues; its id is reused when the agent starts. */
  resumeId = $state<string | null>(null);
  /** The agent the user runs on their own that drives this conversation through RoveTerm. */
  external = $state<string | null>(null);
  /** That agent disconnected, or the sub-agent finished. */
  ended = $state(false);
  finalState = $state<SubtaskEndState | null>(null);
  summary = $state<string | null>(null);
  parentId = $state<string | null>(null);
  hostId = $state<string | null>(null);
  hostLabel = $state<string | null>(null);
  taskId = $state<string | null>(null);
  subtaskId = $state<string | null>(null);
  taskPrompt = $state('');
  historical = $state(false);
  historyStatus = $state<'idle' | 'loading' | 'loaded' | 'error'>('idle');
  historyError = $state('');

  async loadSubagentHistory(): Promise<void> {
    const id = this.id;
    if (!id || !this.historical || this.historyStatus === 'loading' || this.historyStatus === 'loaded') return;
    this.historyStatus = 'loading';
    this.historyError = '';
    try {
      const records = await aiRecords(id);
      // A live start can reuse this chat while the history request is in flight.
      if (!this.historical || ai.subagent(id) !== this) return;
      this.items = itemsFromRecords(records, { asSubagent: true });
      this.historyStatus = 'loaded';
    } catch (error) {
      if (!this.historical || ai.subagent(id) !== this) return;
      this.historyError = errorText(error);
      this.historyStatus = 'error';
    }
  }

  finishSubagent(state?: SubtaskEndState, summary?: string | null): void {
    this.ended = true;
    this.busy = false;
    if (state !== undefined) this.finalState = state;
    if (summary !== undefined) this.summary = summary;
    for (const item of this.items) {
      if (item.kind === 'approval' && item.answer === undefined) item.answer = null;
    }
  }

  /** What the chat is called: the user's title, or its first question. */
  get name(): string | null {
    if (this.title) return this.title;
    const first = this.items.find((item) => item.kind === 'user');
    return first?.kind === 'user' ? titleOf(first.text) : null;
  }

  constructor(
    readonly key: string,
    readonly context: AiContext,
  ) {
    this.mode = prefs.value.ai.mode;
  }

  /** Approvals still waiting for the user. */
  get waiting(): number {
    return this.items.filter((item) => item.kind === 'approval' && item.answer === undefined).length;
  }

  get canSend(): boolean {
    return canSendPrompt(this.busy, this.starting);
  }

  get starting(): boolean {
    return this.launching || this.preparing || this.stopping;
  }

  get hasUserMessage(): boolean {
    return this.items.some((item) => item.kind === 'user');
  }

  get canAttachTerminal(): boolean {
    return !this.stopping && canChangeTerminal(this);
  }

  private last(): ChatItem | undefined {
    return this.items[this.items.length - 1];
  }

  /** The connection row of the latest turn, if it has one. */
  private connection(): Extract<ChatItem, { kind: 'connection' }> | undefined {
    for (let at = this.items.length - 1; at >= 0; at -= 1) {
      const item = this.items[at];
      if (item?.kind === 'user' || item?.kind === 'delegation') return undefined;
      if (item?.kind === 'connection') return item;
    }
    return undefined;
  }

  /** The agent went on after a connection problem. */
  private reconnected(): void {
    const open = this.connection();
    if (open?.state === 'retrying') open.state = 'recovered';
  }

  handle(event: AiEvent): void {
    switch (event.event) {
      case 'update': {
        const update = event.update;
        if (update.kind === 'message' && connectionProblem(update.text) && update.text.length < 2000) {
          // A warning the agent passes on while it reconnects, not part of its reply.
          const open = this.connection();
          if (open?.state === 'retrying') {
            open.retries += 1;
            open.detail = update.text.trim();
          } else {
            this.items.push({ kind: 'connection', detail: update.text.trim(), retries: 1, state: 'retrying' });
          }
          break;
        }
        this.reconnected();
        if (update.kind === 'message') {
          const last = this.last();
          if (last?.kind === 'agent' && last.messageId === update.message_id) last.text += update.text;
          else this.items.push({ kind: 'agent', text: update.text, messageId: update.message_id });
        } else if (update.kind === 'thought') {
          const last = this.last();
          if (last?.kind === 'thought') last.text += update.text;
          else this.items.push({ kind: 'thought', text: update.text });
        } else if (update.kind === 'tool_call') {
          const existing = this.items.find((item): item is Extract<ChatItem, { kind: 'tool' }> => item.kind === 'tool' && item.call.id === update.call.id);
          if (existing) {
            const call = update.call;
            existing.call = {
              ...existing.call,
              title: call.title ?? existing.call.title,
              kind: call.kind ?? existing.call.kind,
              status: call.status ?? existing.call.status,
              content: call.content.length > 0 ? call.content : existing.call.content,
              locations: call.locations.length > 0 ? call.locations : existing.call.locations,
              raw_input: call.raw_input ?? existing.call.raw_input,
            };
          } else {
            this.items.push({ kind: 'tool', call: update.call });
          }
        } else if (update.kind === 'plan') {
          this.plan = update.entries;
        } else if (update.kind === 'usage') {
          this.usage = { used: update.used, size: update.size };
          if (update.size > 0) this.contextWindow = update.size;
        } else if (update.kind === 'commands') {
          this.commands = update.commands;
        } else if (update.kind === 'compacted') {
          this.items.push({ kind: 'compacted', summary: update.summary });
        } else if (update.kind === 'queue_updated') {
          this.queue = update.items;
        } else if (update.kind === 'user_injected') {
          this.items.push({ kind: 'user', text: update.text });
        } else if (update.kind === 'stats') {
          const { kind: _kind, ...stats } = update;
          this.stats = stats;
          if (stats.session) {
            this.sessionStats = stats.session;
            this.cache = {
              input: stats.session.total_input_tokens,
              cached: stats.session.total_cached_tokens,
            };
          } else {
            this.cache = addCache(this.cache, stats);
          }
          if (stats.context_breakdown) this.contextBreakdown = stats.context_breakdown;
        } else if (update.kind === 'config_options') {
          this.options = update.options.filter((option) => option.category !== 'mode');
        }
        break;
      }
      case 'approval':
        this.items.push({
          kind: 'approval',
          requestId: event.request_id,
          operation: event.operation,
          assessment: event.assessment,
          rememberable: event.rememberable,
          agentTool: event.agent_tool,
          review: event.review,
          answer: undefined,
          outcome: null,
        });
        break;
      case 'approved': {
        const item = waitingApproval(this.items, event.request_id);
        if (item) item.answer = event.answer;
        break;
      }
      case 'reviewed':
        this.reviewed = event.allowed ? { operation: JSON.stringify(event.operation), reviewer: event.reviewer } : null;
        break;
      case 'executing': {
        const approval = approvalFor(this.items, event.operation);
        if (approval) {
          approval.operationId = event.operation_id;
          approval.startedAt = Date.now();
        } else if (event.operation.op !== 'agent_tool') {
          const reviewer = this.reviewed?.operation === JSON.stringify(event.operation) ? this.reviewed.reviewer : undefined;
          this.items.push({
            kind: 'operation',
            operationId: event.operation_id,
            operation: event.operation,
            assessment: event.assessment,
            approved: event.approved,
            outcome: null,
            reviewer,
            startedAt: Date.now(),
          });
          if (reviewer) this.reviewed = null;
        }
        break;
      }
      case 'executed': {
        // The result of a running or approved operation completes its existing row.
        const pending = pendingOperationFor(this.items, event.operation, event.operation_id);
        if (pending) pending.outcome = event.outcome;
        // The agent's own tools show as tool items; operations here are RoveTerm's.
        else if (event.operation.op !== 'agent_tool') {
          const reviewer = this.reviewed?.operation === JSON.stringify(event.operation) ? this.reviewed.reviewer : undefined;
          this.items.push({
            kind: 'operation',
            operationId: event.operation_id,
            operation: event.operation,
            assessment: event.assessment,
            approved: event.approved,
            outcome: event.outcome,
            reviewer,
          });
        }
        this.reviewed = null;
        break;
      }
    }
  }

  private notice(error: unknown, preparing = false): void {
    const text = errorText(error);
    if (!preparing && connectionProblem(text)) {
      const open = this.connection();
      if (open) {
        open.state = 'failed';
        open.detail = text;
      } else {
        this.items.push({ kind: 'connection', detail: text, retries: 0, state: 'failed' });
      }
      return;
    }
    const code = typeof error === 'object' && error !== null && 'code' in error ? String((error as { code: unknown }).code) : null;
    if (preparing) this.prepareErrorAt = this.items.length;
    this.items.push({ kind: 'notice', text, code });
  }

  /** Sends the last message again, after the connection failed. */
  async retry(terminal: SessionId | null): Promise<void> {
    const last = [...this.items].reverse().find((item) => item.kind === 'user');
    if (last?.kind !== 'user') return;
    const open = this.connection();
    if (open) {
      open.state = 'retrying';
      open.retries = 0;
    }
    await this.send(this.request?.text ?? last.text, terminal, true);
  }

  /** Starts the agent without sending anything (to list its models before the first message). */
  async prepare(terminal: SessionId | null): Promise<void> {
    if (this.preparation) return this.preparation;
    if (this.id || this.starting) return;
    await this.prepareSession(terminal);
  }

  /** Restarts an idle session to apply a change to its terminal source. */
  async setAttachTerminal(enabled: boolean, terminal: SessionId | null): Promise<void> {
    if (!this.canAttachTerminal || this.attachTerminal === enabled) return;
    this.attachTerminal = enabled;
    this.prepareTerminal = terminal;
    if (this.preparation) return this.preparation;
    if (this.id) await this.prepareSession(terminal);
  }

  private async prepareSession(terminal: SessionId | null): Promise<void> {
    this.prepareTerminal = terminal;
    this.preparing = true;
    this.preparation = this.openPreparedSession();
    try {
      await this.preparation;
    } finally {
      this.preparation = null;
      this.preparing = false;
    }
  }

  private async openPreparedSession(): Promise<void> {
    try {
      while (!this.stopping) {
        if (this.id) {
          this.wanted = { ...Object.fromEntries(this.options.map((option) => [option.id, option.current])), ...this.wanted };
          this.pendingTitle = !!this.title;
          this.options = [];
          this.commands = [];
          this.usage = null;
          this.contextWindow = null;
          await this.closeSession();
          if (this.stopping) return;
        }
        const attachTerminal = this.attachTerminal;
        await this.start(this.prepareTerminal);
        if (!this.id || attachTerminal === this.attachTerminal) return;
      }
    } catch (error) {
      this.notice(error, true);
    }
  }

  /** Starts the agent; `false` when it could not (a notice says why). */
  private async start(terminal: SessionId | null): Promise<boolean> {
    if (this.id) return true;
    {
      this.launching = true;
      try {
        if (this.prepareErrorAt !== null) {
          this.items.splice(this.prepareErrorAt, 1);
          this.prepareErrorAt = null;
        }
        const agent = this.agent ?? (this.context.kind === 'fleet' ? ai.fleetAgent : ai.defaultAgent);
        if (!agent) throw { code: 'ai.no_agent', message: 'no agent' };
        this.agent = agent;
        const wasResumed = this.resumeId !== null;
        const started = await aiStart(this.context, agent, this.attachTerminal ? terminal : null, this.resumeId, this.selectedModel);
        this.id = started.id;
        this.unlistedSession = !wasResumed;
        this.resumeId = null;
        this.host = started.host;
        this.agentName = started.agent;
        this.options = started.config_options;
        if (started.context_window != null && started.context_window > 0) {
          this.contextWindow = started.context_window;
        }
        ai.byId[started.id] = this;
        if (this.mode !== prefs.value.ai.mode) await aiSetMode(started.id, this.mode);
        for (const [option, value] of Object.entries(this.wanted)) {
          if (this.options.some((entry) => entry.id === option && entry.current !== value)) this.options = await aiSetOption(started.id, option, value);
        }
        this.wanted = {};
        if (this.pendingTitle && this.title) {
          this.title = await ai.renameSession(started.id, this.title);
          this.pendingTitle = false;
        }
      } catch (error) {
        this.notice(error, this.preparing && !this.id);
        return false;
      } finally {
        this.launching = false;
      }
    }
    return true;
  }

  /** Sends the message, starting the agent if needed. A retry keeps the original user row. */
  async send(text: string, terminal: SessionId | null, again = false): Promise<void> {
    if (!this.canSend || !text.trim()) return;
    const request = requestForSend(this.request, text, again, () => crypto.randomUUID());
    if (!again) this.items.push({ kind: 'user', text });
    await this.submit(request, terminal);
  }

  private async submit(request: PromptRequest, terminal: SessionId | null): Promise<void> {
    this.request = request;
    this.lastTerminal = terminal;
    if (!(await this.start(terminal))) return;
    const id = this.id;
    if (!id) return;
    this.prompting = true;
    this.busy = true;
    let completedNormally = false;
    try {
      const reason = await aiPrompt(id, request.text, request.id);
      completedNormally = reason === 'end_turn';
      if (reason !== 'end_turn' && reason !== 'cancelled') {
        const key = `ai.stop.${reason}` as MessageKey;
        this.items.push({ kind: 'notice', text: t(key) === key ? reason : t(key), code: null });
      }
    } catch (error) {
      this.notice(error);
    } finally {
      this.prompting = false;
      this.busy = this.waking;
      if (this.id === id && this.unlistedSession) {
        this.unlistedSession = false;
        ai.notifySessionsChanged();
      }
      if (completedNormally && this.canSend && this.queue.length > 0) {
        void this.drainPendingWhenIdle(this.lastTerminal);
      }
    }
  }

  /** Adds a steering or follow-up message while a turn is running. */
  async enqueue(text: string, mode: DeliveryMode, terminal: SessionId | null): Promise<boolean> {
    const id = this.id;
    const trimmed = text.trim();
    if (!id || !trimmed || this.stopping) return false;
    this.lastTerminal = terminal;
    try {
      await aiEnqueue(id, trimmed, mode);
      if (this.canSend && this.queue.length > 0) {
        void this.drainPendingWhenIdle(terminal);
      }
      return true;
    } catch (error) {
      this.notice(error);
      return false;
    }
  }

  async removeQueued(itemId: string): Promise<boolean> {
    const id = this.id;
    if (!id) return false;
    try {
      return await aiQueueRemove(id, itemId);
    } catch (error) {
      this.notice(error);
      return false;
    }
  }

  async promoteQueued(itemId: string): Promise<boolean> {
    const id = this.id;
    if (!id) return false;
    try {
      return await aiQueuePromote(id, itemId);
    } catch (error) {
      this.notice(error);
      return false;
    }
  }

  async updateQueued(itemId: string, text: string): Promise<boolean> {
    const id = this.id;
    const trimmed = text.trim();
    if (!id || !trimmed) return false;
    try {
      return await aiQueueUpdate(id, itemId, trimmed);
    } catch (error) {
      this.notice(error);
      return false;
    }
  }

  /** Sends one preserved queued prompt immediately when the chat is idle. */
  async sendQueuedNow(item: QueuedPrompt, terminal: SessionId | null): Promise<void> {
    if (!this.canSend) return;
    const removed = await this.removeQueued(item.id);
    if (removed) {
      await this.send(item.text, terminal);
    }
  }

  private async drainPendingWhenIdle(terminal: SessionId | null): Promise<void> {
    if (!this.canSend || !this.id || this.queue.length === 0) return;
    const next = this.queue.find((item) => item.mode === 'steer') ?? this.queue[0];
    if (!next) return;
    await this.sendQueuedNow(next, terminal);
  }

  handleWakeup(active: boolean, error?: { code: string; message: string }): void {
    this.waking = active;
    this.busy = active || this.prompting;
    if (error) this.items.push({ kind: 'notice', text: errorText(error), code: error.code });
  }

  async cancel(): Promise<void> {
    const id = this.id ?? this.resumeId;
    if (id) await aiCancel(id).catch((error: unknown) => this.notice(error));
  }

  async answer(requestId: number, answer: AiAnswer): Promise<void> {
    if (this.id) await aiAnswer(this.id, requestId, answer).catch((error: unknown) => this.notice(error));
  }

  /** The value of setting `option`: chosen, or as the agent reports it. */
  optionValue(option: ConfigOption): string {
    return this.wanted[option.id] ?? option.current;
  }

  /** Sets one of the agent's settings, or remembers it until the agent starts. */
  selectedModel = $state<string | null>(null);
  async selectModel(provider: string, model: string): Promise<void> {
    if (this.busy || this.starting) return;
    this.launching = true;
    try {
      if (this.id) {
        const prevUsage = this.usage;
        const prevWindow = this.contextWindow;
        this.usage = null;
        this.contextWindow = null;
        try {
          this.options = await aiSelectModel(this.id, provider, model);
        } catch (error) {
          this.usage = prevUsage;
          this.contextWindow = prevWindow;
          throw error;
        }
      }
      this.agent = `builtin:${provider}`;
      this.selectedModel = model;
    } catch (error) {
      this.notice(error);
    } finally {
      this.launching = false;
    }
  }

  async setOption(option: string, value: string): Promise<void> {
    if (!this.id) {
      this.wanted = { ...this.wanted, [option]: value };
      return;
    }
    try {
      this.options = await aiSetOption(this.id, option, value);
    } catch (error) {
      this.notice(error);
    }
  }

  /** Names the chat and persists the title once it has a session. */
  async rename(title: string): Promise<void> {
    const trimmed = title.trim();
    if (!trimmed) return;
    const previous = this.title;
    const id = this.id ?? this.resumeId;
    this.title = trimmed;
    if (id) {
      try {
        this.title = await ai.renameSession(id, trimmed);
        this.pendingTitle = false;
      } catch (error) {
        if (this.title === trimmed) this.title = previous;
        this.notice(error);
      }
    } else {
      this.pendingTitle = true;
    }
  }

  async setMode(mode: AiMode): Promise<void> {
    this.mode = mode;
    if (this.id) await aiSetMode(this.id, mode).catch((error: unknown) => this.notice(error));
  }

  /** Ends the agent before the store replaces the chat. */
  async stop(): Promise<void> {
    this.stopping = true;
    this.stopTask ??= this.finishStop();
    await this.stopTask;
  }

  private async finishStop(): Promise<void> {
    await this.preparation;
    await this.closeSession().catch((error: unknown) => console.warn('stopping the agent failed', error));
  }

  private async closeSession(): Promise<void> {
    const id = this.id;
    this.id = null;
    this.waking = false;
    this.busy = false;
    this.queue = [];
    if (id) {
      delete ai.byId[id];
      await aiStop(id);
    }
  }
}

class AiStore {
  /** Not reactive itself, so looking up a chat from a derived value may create it; `version`
   *  changes when a chat is replaced. */
  private chats = new Map<string, Chat>();
  private subagents = new Map<string, Chat>();
  private subagentVersion = $state(0);
  requestedSubagent = $state<SubagentSelection | null>(null);
  version = $state(0);
  sessionsVersion = $state(0);
  /** Chats by backend session id, for routing events. */
  byId: Record<string, Chat> = {};
  /** The agents of this device; `null` until listed. */
  agents = $state<AgentList | null>(null);
  private listening = false;

  /** Approvals waiting for the user, across all conversations. */
  get waiting(): number {
    void this.version;
    void this.subagentVersion;
    return waitingCount(this.chats.values()) + waitingCount(this.subagents.values());
  }

  /** The first conversation with an approval waiting for the user. */
  firstWaiting(): Chat | null {
    void this.version;
    void this.subagentVersion;
    return firstWaitingChat(this.subagents.values()) ?? firstWaitingChat(this.chats.values());
  }

  private clearSubagents(...ids: (string | null | undefined)[]): void {
    const parents = new Set(ids.filter((id): id is string => !!id));
    if (!parents.size) return;
    this.requestedSubagent = purgeSubagents(this.subagents, this.byId, parents, this.requestedSubagent);
    this.subagentVersion += 1;
  }

  chat(context: AiContext): Chat {
    void this.version;
    const key = contextKey(context);
    let chat = this.chats.get(key);
    if (!chat) {
      chat = new Chat(key, context);
      this.chats.set(key, chat);
    }
    return chat;
  }

  /** Starts a new conversation for `chat`'s context, with `agent` when given. */
  async reset(chat: Chat, agent: string | null = chat.agent): Promise<void> {
    const id = chat.id;
    await chat.stop();
    if (this.chats.get(chat.key) !== chat) return;
    if (chat.context.kind === 'fleet') this.clearSubagents(id, chat.resumeId);
    const next = new Chat(chat.key, chat.context);
    next.agent = agent;
    next.mode = chat.mode;
    next.attachTerminal = chat.attachTerminal;
    this.chats.set(chat.key, next);
    this.version += 1;
  }

  /** Opens earlier session `summary` (with its `records`) as the chat of its host: it is shown
   *  again and goes on with the same agent at the next message. */
  async resume(summary: AiSessionSummary, records: AiRecord[]): Promise<void> {
    if (!summary.context || !summary.agent_ref || summary.role === 'subagent') return;
    const key = contextKey(summary.context);
    const current = this.chats.get(key);
    if (current?.id === summary.id || current?.resumeId === summary.id) return;
    const oldId = current?.id;
    const oldResumeId = current?.resumeId;
    if (current) await current.stop();
    if (this.chats.get(key) !== current) return;
    if (summary.context.kind === 'fleet') {
      this.clearSubagents(oldId, oldResumeId);
      for (const child of summary.children) {
        this.rememberSubagent(summary.id, child.id, child.host ?? child.title ?? t('ai.role.subagent'), child.context?.kind === 'host' ? child.context.host_id : null);
      }
    }
    const chat = new Chat(key, summary.context);
    chat.agent = summary.agent_ref;
    chat.selectedModel = summary.model;
    chat.resumeId = summary.id;
    chat.title = summary.title;
    chat.items = itemsFromRecords(records);
    this.chats.set(key, chat);
    this.version += 1;
  }

  /** Deletes conversation `id`; a panel showing it starts a new conversation. */
  async delete(id: string): Promise<void> {
    await aiDelete(id);
    ops.clearConversation(id);
    for (const chat of [...this.chats.values()]) {
      if (chat.id === id || chat.resumeId === id) await this.reset(chat);
    }
    this.clearSubagents(id);
    this.notifySessionsChanged();
  }

  async renameSession(id: string, title: string): Promise<string> {
    const saved = await aiRename(id, title);
    for (const chat of this.chats.values()) {
      if (chat.id === id || chat.resumeId === id) chat.title = saved;
    }
    this.notifySessionsChanged();
    return saved;
  }

  notifySessionsChanged(): void {
    this.sessionsVersion += 1;
  }

  /** Switches `chat` to `agent`: the conversation starts over when an agent was already talking. */
  async switchAgent(chat: Chat, agent: string): Promise<void> {
    if (chat.agent === agent) return;
    if (chat.id || chat.starting || chat.items.length > 0) await this.reset(chat, agent);
    else {
      chat.prestartedAgent = null;
      chat.agent = agent;
    }
  }

  async refreshAgents(): Promise<void> {
    this.agents = await aiAgents();
  }

  /** The fleet lead's agent: RoveTerm's assistant with the default provider when that is one,
   *  else the first provider. */
  get fleetAgent(): string | null {
    const builtin = (this.agents?.agents ?? []).filter((agent) => agent.enabled && agent.kind === 'builtin');
    return builtin.find((agent) => agent.agent === this.agents?.default)?.agent ?? builtin[0]?.agent ?? null;
  }

  /** The agent new conversations use: the default when it is available, else the first. */
  get defaultAgent(): string | null {
    const list = this.agents;
    if (!list) return null;
    const usable = list.agents.filter((agent) => agent.enabled);
    return usable.some((agent) => agent.agent === list.default) ? list.default : (usable[0]?.agent ?? null);
  }

  /** Conversations agents the user runs have on `context`'s host, newest first. */
  externalOn(context: AiContext): Chat[] {
    void this.version;
    const key = contextKey(context);
    return [...this.chats.values()].filter((chat) => chat.external !== null && contextKey(chat.context) === key).reverse();
  }

  /** Takes a conversation an agent the user runs started, or its end. */
  private external(event: ExternalEvent): void {
    if ('ended' in event) {
      const chat = this.byId[event.id];
      if (!chat) return;
      chat.ended = true;
      // Nothing to look back at: it goes.
      if (chat.items.length === 0) {
        this.chats.delete(chat.key);
        delete this.byId[event.id];
      }
      this.version += 1;
      return;
    }
    const chat = new Chat(`external:${event.id}`, event.context);
    chat.id = event.id;
    chat.external = event.agent;
    chat.title = event.agent;
    this.chats.set(chat.key, chat);
    this.byId[event.id] = chat;
    this.version += 1;
  }

  private subtask(event: SubtaskEvent): void {
    if ('ended' in event) {
      const chat = this.subagents.get(event.id);
      if (chat && (!event.parent || event.parent === chat.parentId)) chat.finishSubagent(event.state, event.summary);
      return;
    }
    const fleetLead = this.chats.get('fleet');
    const lead = this.byId[event.parent] ?? (fleetLead?.resumeId === event.parent ? fleetLead : undefined);
    if (!lead) return;
    const chat = startSubagent(this.subagents, event, () => {
      const sub = new Chat(`sub:${event.id}`, { kind: 'fleet' });
      sub.id = event.id;
      return sub;
    }, lead.items);
    this.byId[event.id] = chat;
    this.subagentVersion += 1;
  }

  /** Adds an archived worker from the parent's history or task list. */
  rememberSubagent(parentId: string, id: string, hostLabel: string, hostId: string | null = null): Chat {
    const existing = this.subagents.get(id);
    if (existing) return existing;
    const chat = new Chat(`sub:${id}`, { kind: 'fleet' });
    chat.id = id;
    chat.parentId = parentId;
    chat.hostLabel = hostLabel;
    chat.hostId = hostId;
    chat.historical = true;
    chat.ended = true;
    this.subagents.set(id, chat);
    this.subagentVersion += 1;
    return chat;
  }

  subagent(id: string): Chat | undefined {
    void this.subagentVersion;
    return this.subagents.get(id);
  }

  subagentsOf(parentId: string | null): Chat[] {
    void this.subagentVersion;
    if (!parentId) return [];
    return [...this.subagents.values()].filter((chat) => chat.parentId === parentId);
  }

  openSubagent(parentId: string, id: string): void {
    if (this.subagent(id)?.parentId === parentId) this.requestedSubagent = { parentId, id };
  }

  /** Forgets an ended conversation of an agent the user runs (it stays in the history). */
  dismiss(chat: Chat): void {
    if (!chat.ended) return;
    this.chats.delete(chat.key);
    if (chat.id) delete this.byId[chat.id];
    this.version += 1;
  }

  /** Scheduled runs that ended since the reports were last looked at. */
  unreadReports = $state(0);
  /** Called with each scheduled run that ends. */
  private reportListeners = new Set<(event: ReportEvent) => void>();

  /** Calls `listener` for each scheduled run that ends, until the returned function is called. */
  onReport(listener: (event: ReportEvent) => void): () => void {
    this.reportListeners.add(listener);
    return () => this.reportListeners.delete(listener);
  }

  /** Routes backend events to their chats; called once. */
  listen(): void {
    if (this.listening) return;
    this.listening = true;
    void ops.listen();
    onAiUpdate((id, event) => this.byId[id]?.handle(event)).catch((error: unknown) => console.warn('AI events unavailable', error));
    onAiTurn((event) => this.byId[event.id]?.handleWakeup(event.active, event.error)).catch((error: unknown) => console.warn('AI turn events unavailable', error));
    onAiExternal((event) => this.external(event)).catch((error: unknown) => console.warn('outside agent events unavailable', error));
    onAiSubtask((event) => this.subtask(event)).catch((error: unknown) => console.warn('sub-agent events unavailable', error));
    onAiAuditChanged((event) => {
      if (
        event.session_id === null ||
        event.kind === 'ai/session_started' ||
        event.kind === 'ai/renamed' ||
        event.kind === 'ai/deleted' ||
        event.kind === 'ai/synced' ||
        event.kind === 'ai/model_changed'
      ) {
        this.notifySessionsChanged();
      }
    }).catch((error: unknown) => console.warn('audit events unavailable', error));
    onAiReport((event) => {
      this.unreadReports += 1;
      for (const listener of this.reportListeners) listener(event);
    }).catch((error: unknown) => console.warn('report events unavailable', error));
  }
}

export const ai = new AiStore();
