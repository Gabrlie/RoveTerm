<script lang="ts">
  // Unified 3-in-1 usage popover: context window & breakdown, cumulative token usage,
  // session timing stats, and (for Codex / Claude Code) plan limits.
  import { errorText, t, type MessageKey } from '../i18n';
  import { aiQuota, type AiQuota, type ContextBreakdown, type QuotaWindow, type RequestStats, type SessionStats } from '../ipc';
  import Icon from '../ui/Icon.svelte';
  import IconButton from '../ui/IconButton.svelte';
  import {
    compactTokens,
    contextMeter,
    contextSegments,
    effectiveTokenTotals,
    exactTokens,
    formatDurationParts,
    formatPercent,
    ringProgress,
    speed,
    usageTone,
    windowName,
    type CacheTotals,
  } from './quota';

  interface Props {
    /** The chat's agent (`acp:codex`…), or null. */
    agent: string | null;
    usage: { used: number; size: number } | null;
    windowSize: number | null;
    /** The built-in assistant's last request. */
    stats?: RequestStats | null;
    /** Context breakdown across system prompt, tool definitions, and conversation messages. */
    breakdown?: ContextBreakdown | null;
    /** Cumulative session statistics across turns and steps. */
    sessionStats?: SessionStats | null;
    /** The conversation's input and cached tokens so far. */
    cache?: CacheTotals | null;
    /** A turn is running; the context is read again when it ends. */
    busy?: boolean;
  }

  let {
    agent,
    usage,
    windowSize,
    stats = null,
    breakdown = null,
    sessionStats = null,
    cache = null,
    busy = false,
  }: Props = $props();

  let open = $state(false);
  let root = $state<HTMLDivElement>();
  let trigger = $state<HTMLButtonElement>();
  let request = 0;
  let quota = $state<AiQuota | null>(null);
  let loading = $state(false);
  let problem = $state('');

  /** Agents whose plan limits can be read. */
  const QUOTA_AGENTS = new Set(['acp:codex', 'acp:claude']);
  const hasQuota = $derived(!!agent && QUOTA_AGENTS.has(agent));
  const meter = $derived(contextMeter(usage ?? quota?.context ?? null, windowSize, stats));
  const arcFill = $derived(ringProgress(meter.percent));
  const display = $derived(
    meter.percent !== null ? formatPercent(meter.percent)
      : meter.filled !== null ? compactTokens(meter.filled)
      : '—',
  );
  const hint = $derived(
    meter.percent !== null ? t('ai.quota.context', { percent: Math.round(meter.percent) })
      : meter.filled !== null ? t('ai.quota.contextTokens', { tokens: compactTokens(meter.filled) })
      : t('ai.quota.contextUnknown'),
  );
  const segments = $derived(contextSegments(breakdown, meter.context?.size ?? null));
  const hasBreakdown = $derived(
    !!breakdown && (breakdown.system_tokens + breakdown.tools_tokens + breakdown.messages_tokens > 0),
  );
  const tokenTotals = $derived(effectiveTokenTotals(sessionStats, stats, cache));
  const ttftMs = $derived(sessionStats?.avg_first_token_ms ?? stats?.first_token_ms ?? null);
  const tpsValue = $derived(sessionStats?.avg_tokens_per_second ?? stats?.tokens_per_second ?? null);
  const hasSessionSection = $derived(
    !!(sessionStats && (sessionStats.steps > 0 || sessionStats.turns > 0 || sessionStats.model_ms > 0 || sessionStats.tool_ms > 0))
    || ttftMs !== null
    || tpsValue !== null,
  );

  function durationText(ms: number): string {
    const formatted = formatDurationParts(ms);
    return t(formatted.key, formatted.params);
  }

  async function load(refresh: boolean): Promise<void> {
    if (!agent || !hasQuota) return;
    const asked = agent;
    const ticket = ++request;
    loading = true;
    problem = '';
    try {
      const read = await aiQuota(asked, refresh);
      // An answer for an agent no longer shown is dropped.
      if (ticket === request && agent === asked) quota = read;
    } catch (error) {
      if (ticket === request && agent === asked) problem = errorText(error);
    } finally {
      if (ticket === request) loading = false;
    }
  }

  function toggle(): void {
    open = !open;
    if (open && !quota && !loading) void load(false);
  }

  function name(window: QuotaWindow): string {
    const named = windowName(window);
    return named.key ? t(`ai.quota.${named.key}` as MessageKey, { n: named.count }) : named.label;
  }

  function resets(window: QuotaWindow): string {
    if (window.resets_at) {
      const at = new Date(window.resets_at);
      const sameDay = at.toDateString() === new Date().toDateString();
      return t('ai.quota.resets', { time: sameDay ? at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : at.toLocaleString([], { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' }) });
    }
    return window.resets_text ?? '';
  }

  function onWindowPointer(event: PointerEvent): void {
    if (open && root && !root.contains(event.target as Node)) open = false;
  }

  function onKey(event: KeyboardEvent): void {
    if (event.key !== 'Escape' || event.defaultPrevented || !open) return;
    event.preventDefault();
    open = false;
    trigger?.focus();
  }

  // A new agent has other limits.
  $effect(() => {
    void agent;
    request += 1;
    quota = null;
    problem = '';
    loading = false;
  });

  // Codex's context is read from its logs, cheaply: at the start and after every turn.
  $effect(() => {
    if (agent === 'acp:codex' && !busy) void load(false);
  });
</script>

<svelte:window onpointerdown={onWindowPointer} onkeydown={onKey} />

<div class="meter" bind:this={root}>
  <button type="button" class="ring {meter.tone}" bind:this={trigger} onclick={toggle} aria-expanded={open} aria-haspopup="dialog" title={hint} aria-label={t('ai.sidebar.usageLabel', { usage: hint })}>
    <svg viewBox="0 0 20 20" width="13" height="13" aria-hidden="true">
      <circle cx="10" cy="10" r="7" class="track" />
      {#if arcFill > 0}
        <circle cx="10" cy="10" r="7" pathLength="100" class="fill" stroke-dasharray={`${arcFill} 100`} />
      {:else if meter.filled !== null}
        <circle cx="10" cy="10" r="2" class="dot" />
      {/if}
    </svg>
    <span>{display}</span>
  </button>
  {#if open}
    <div class="popover" role="dialog" aria-label={t('ai.quota.title')}>
      <div class="block context-block">
        <div class="row head">
          {#if meter.percent !== null}
            <span class="context-heading">
              <span class="muted">{t('ai.quota.contextUsedLabel')}</span>
              <strong class="pct {meter.tone}">{display}</strong>
            </span>
          {:else}
            <span class="section-title">{t('ai.quota.contextLabel')}</span>
          {/if}
          {#if meter.context}
            <strong class="strong-value">{hasBreakdown ? '~' : ''}{compactTokens(meter.context.used)} / {compactTokens(meter.context.size)}</strong>
          {:else if meter.filled !== null}
            <strong class="strong-value">{compactTokens(meter.filled)} tok</strong>
          {:else}
            <span class="value">{t('ai.quota.contextUnknown')}</span>
          {/if}
        </div>
        {#if segments}
          <div class="seg-bar" role="presentation">
            {#if segments.system > 0}<span class="seg system" style:width={`${segments.system}%`}></span>{/if}
            {#if segments.tools > 0}<span class="seg tools" style:width={`${segments.tools}%`}></span>{/if}
            {#if segments.messages > 0}<span class="seg messages" style:width={`${segments.messages}%`}></span>{/if}
          </div>
        {:else if meter.percent !== null}
          <div class="bar {meter.tone}"><span style:width={`${meter.percent}%`}></span></div>
        {/if}
        {#if hasBreakdown && breakdown}
          <div class="breakdown">
            <div class="row">
              <span class="legend"><span class="swatch system" aria-hidden="true"></span>{t('ai.quota.contextBreakdown.system')}</span>
              <span class="value strong-soft">~{compactTokens(breakdown.system_tokens)}</span>
            </div>
            <div class="row">
              <span class="legend"><span class="swatch tools" aria-hidden="true"></span>{t('ai.quota.contextBreakdown.tools')}</span>
              <span class="value strong-soft">~{compactTokens(breakdown.tools_tokens)}</span>
            </div>
            <div class="row">
              <span class="legend"><span class="swatch messages" aria-hidden="true"></span>{t('ai.quota.contextBreakdown.messages')}</span>
              <span class="value strong-soft">~{compactTokens(breakdown.messages_tokens)}</span>
            </div>
          </div>
        {/if}
      </div>

      {#if tokenTotals}
        <div class="section">
          <div class="row head">
            <span class="section-title"><Icon name="database" size={13} />{t('ai.quota.tokenUsage')}</span>
            <strong class="strong-value">{exactTokens(tokenTotals.total)} tok</strong>
          </div>
          <div class="rows">
            <div class="row" title={t('ai.quota.cacheHint')}>
              <span class="muted">{t('ai.quota.cache')}</span>
              <span class="value">{tokenTotals.cacheHit !== null ? `${Math.round(tokenTotals.cacheHit)}%` : '—'}</span>
            </div>
            <div class="row">
              <span class="muted">{t('ai.quota.uncachedInput')}</span>
              <span class="value">{exactTokens(tokenTotals.uncachedInput)} tok</span>
            </div>
            <div class="row">
              <span class="muted">{t('ai.quota.cacheRead')}</span>
              <span class="value">{exactTokens(tokenTotals.cachedRead)} tok</span>
            </div>
            <div class="row">
              <span class="muted">{t('ai.quota.totalOutput')}</span>
              <span class="value">{exactTokens(tokenTotals.output)} tok</span>
            </div>
          </div>
        </div>
      {/if}

      {#if hasSessionSection}
        <div class="section">
          <div class="row head">
            <span class="section-title"><Icon name="gauge" size={13} />{t('ai.quota.sessionStats')}</span>
            {#if sessionStats && (sessionStats.turns > 0 || sessionStats.steps > 0)}
              <strong class="strong-value">{t('ai.quota.turnsSteps', { turns: sessionStats.turns, steps: sessionStats.steps })}</strong>
            {/if}
          </div>
          <div class="rows">
            {#if sessionStats}
              <div class="row">
                <span class="muted">{t('ai.quota.modelTime')}</span>
                <span class="value">{durationText(sessionStats.model_ms)}</span>
              </div>
              <div class="row">
                <span class="muted">{t('ai.quota.toolTime')}</span>
                <span class="value">{durationText(sessionStats.tool_ms)}</span>
              </div>
            {/if}
            <div class="row">
              <span class="muted">{t('ai.quota.avgTtft')}</span>
              <span class="value">{ttftMs !== null ? durationText(ttftMs) : '—'}</span>
            </div>
            <div class="row">
              <span class="muted">{t('ai.quota.outputTps')}</span>
              <span class="value">{tpsValue !== null ? speed(tpsValue) : '—'}</span>
            </div>
          </div>
        </div>
      {/if}

      {#if hasQuota}
        <div class="section">
          <div class="row head">
            <span class="title">{t('ai.sidebar.planLimits')}</span>
            <IconButton icon="refresh" small label={t('ai.quota.refresh')} disabled={loading} onclick={() => void load(true)} />
          </div>
          {#if loading && !quota}
            <p class="note">{t('ai.quota.loading')}</p>
          {:else if problem}
            <p class="note error">{problem}</p>
          {:else if quota && quota.windows.length === 0}
            <p class="note">{t('ai.quota.none')}</p>
          {:else if quota}
            {#each quota.windows as window, index (index)}
              <div class="item">
                <div class="row"><span>{name(window)}</span><span class="value">{Math.round(window.used_percent)}%</span></div>
                <div class="bar {usageTone(window.used_percent)}"><span style:width={`${Math.min(100, Math.max(0, window.used_percent))}%`}></span></div>
                {#if resets(window)}<p class="note">{resets(window)}</p>{/if}
              </div>
            {/each}
            <p class="note">{t('ai.quota.asOf', { time: new Date(quota.as_of).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) })}</p>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .meter {
    flex: none;
    margin-left: auto;
  }
  .ring,
  .bar {
    --meter-color: var(--accent);
  }
  .warning {
    --meter-color: var(--warning);
  }
  .danger {
    --meter-color: var(--danger);
  }
  .ring {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 20px;
    padding: 0 5px;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--fg-muted);
    font: inherit;
    font-size: var(--text-caption);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    cursor: pointer;
    transition:
      background-color var(--dur-fast) var(--ease-out),
      color var(--dur-fast) var(--ease-out);
  }
  .ring:hover {
    background: var(--fill-hover);
    color: var(--fg);
  }
  .ring[aria-expanded='true'] {
    background: var(--fill);
    color: var(--fg);
  }
  .ring.warning,
  .ring.danger {
    color: var(--meter-color);
  }
  svg {
    flex: none;
    transform: rotate(-90deg);
  }
  circle {
    fill: none;
    stroke-width: 2.6;
  }
  .track {
    stroke: var(--fill-pressed);
  }
  .fill {
    stroke: var(--meter-color);
    stroke-linecap: round;
  }
  .dot {
    fill: var(--fg-muted);
  }
  .popover {
    position: absolute;
    right: 0;
    bottom: calc(100% + 8px);
    z-index: 20;
    display: grid;
    gap: var(--space-3);
    width: min(100%, 316px);
    max-height: min(440px, 64vh);
    overflow-y: auto;
    padding: var(--space-3);
    border: none;
    border-radius: var(--radius-md);
    background: var(--material-popover);
    box-shadow: var(--glass-edge), var(--shadow-lg);
    font-size: var(--text-footnote);
    overscroll-behavior: contain;
    animation: pop var(--dur-fast) var(--ease-out);
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
  }
  .block {
    display: grid;
    gap: 8px;
  }
  .section {
    display: grid;
    gap: 8px;
    padding-top: var(--space-2);
    border-top: 1px solid var(--separator);
  }
  .rows,
  .breakdown {
    display: grid;
    gap: 6px;
  }
  .head {
    min-height: 20px;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 2px var(--space-2);
    min-width: 0;
  }
  .context-heading {
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
  }
  .pct {
    color: var(--fg);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .pct.warning {
    color: var(--warning);
  }
  .pct.danger {
    color: var(--danger);
  }
  .section-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--fg);
    font-weight: 600;
  }
  .muted {
    color: var(--fg-muted);
  }
  .title {
    margin: 0;
    color: var(--fg-muted);
    font-size: 11px;
    font-weight: 600;
  }
  .item {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .strong-value {
    margin-left: auto;
    color: var(--fg);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    text-align: right;
  }
  .value {
    margin-left: auto;
    color: var(--fg-muted);
    font-variant-numeric: tabular-nums;
    text-align: right;
  }
  .strong-soft {
    color: var(--fg);
    font-weight: 500;
  }
  .legend {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    color: var(--fg-muted);
  }
  .swatch {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    flex: none;
  }
  .swatch.system,
  .seg.system {
    background: #9ca3af;
  }
  .swatch.tools,
  .seg.tools {
    background: #a78bfa;
  }
  .swatch.messages,
  .seg.messages {
    background: var(--accent);
  }
  .seg-bar {
    display: flex;
    align-items: stretch;
    gap: 2px;
    height: 6px;
    border-radius: 999px;
    background: var(--fill-hover);
    overflow: hidden;
  }
  .seg {
    display: block;
    min-width: 2px;
    height: 100%;
    border-radius: 999px;
  }
  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--fill-hover);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    border-radius: 999px;
    background: var(--meter-color);
  }
  .note {
    margin: 0;
    color: var(--fg-muted);
    font-size: 11px;
  }
  .error {
    color: var(--danger);
  }
</style>
