// How plan usage reads: which window a limit is, and how full the context is.
import type { ContextBreakdown, QuotaWindow, RequestStats, SessionStats } from '../ipc';

/** A window's name: the agent's own, else by its length (`five_hours`, `week`, or minutes). */
export function windowName(window: QuotaWindow): { key: 'fiveHours' | 'week' | 'hours' | 'days' | null; count: number; label: string } {
  if (window.label) return { key: null, count: 0, label: window.label };
  const minutes = window.minutes ?? 0;
  if (minutes >= 280 && minutes <= 320) return { key: 'fiveHours', count: 5, label: '' };
  if (minutes >= 10_000 && minutes <= 10_200) return { key: 'week', count: 7, label: '' };
  if (minutes >= 1440) return { key: 'days', count: Math.round(minutes / 1440), label: '' };
  return { key: 'hours', count: Math.max(1, Math.round(minutes / 60)), label: '' };
}

/** Percent of the context window used, 0–100. */
export function contextPercent(usage: { used: number; size: number } | null): number | null {
  if (!usage || usage.size <= 0) return null;
  return Math.min(100, Math.max(0, (usage.used / usage.size) * 100));
}

export function usageTone(percent: number | null): 'normal' | 'warning' | 'danger' {
  if (percent !== null && percent >= 95) return 'danger';
  if (percent !== null && percent >= 80) return 'warning';
  return 'normal';
}

/** Use reported context first, then estimate from the last request and configured window. */
export function contextMeter(
  usage: { used: number; size: number } | null,
  windowSize: number | null,
  stats: Parameters<typeof contextTokens>[0],
) {
  const filled = usage?.used ?? contextTokens(stats);
  const context = usage && usage.size > 0 ? usage
    : windowSize !== null && windowSize > 0 ? { used: filled ?? 0, size: windowSize }
    : null;
  const percent = contextPercent(context);
  return { context, percent, filled: percent === null ? filled : null, tone: usageTone(percent) };
}

/** `123456` as `123k`. */
export function tokens(count: number): string {
  if (count >= 1_000_000) return `${(count / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`;
  if (count >= 1000) return `${Math.round(count / 1000)}k`;
  return String(count);
}

/** Output speed as `42 tok/s` (one decimal below 10). */
export function speed(tokensPerSecond: number): string {
  return `${tokensPerSecond < 10 ? tokensPerSecond.toFixed(1) : Math.round(tokensPerSecond)} tok/s`;
}

/** A wait as `850 ms` or `1.2 s`. */
export function wait(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`;
}

/** Tokens the conversation fills after the last request (its input and its reply), if known. */
export function contextTokens(stats: { input_tokens: number | null; output_tokens: number | null } | null): number | null {
  if (stats?.input_tokens == null) return null;
  return stats.input_tokens + (stats.output_tokens ?? 0);
}

/** Input and cached tokens summed over the requests that reported their cache. */
export interface CacheTotals {
  input: number;
  cached: number;
}

/** `totals` with request `stats` added, when it reported its cache. */
export function addCache(totals: CacheTotals, stats: { input_tokens: number | null; cached_tokens: number | null }): CacheTotals {
  if (stats.input_tokens == null || stats.cached_tokens == null) return totals;
  return { input: totals.input + stats.input_tokens, cached: totals.cached + stats.cached_tokens };
}

/** Percent of `input` tokens read from the cache, or null when nothing was counted. */
export function cacheRate(cached: number | null, input: number | null): number | null {
  if (cached == null || input == null || input <= 0) return null;
  return Math.min(100, (cached / input) * 100);
}

/** Fallback context window sizes for well-known models when neither provider nor user sets one. */
export function knownContextWindow(model: string | null | undefined): number | null {
  const raw = model?.trim().toLowerCase();
  if (!raw) return null;
  const name = raw.includes('/') ? (raw.split('/').pop() ?? raw) : raw;
  if (name.startsWith('deepseek-flash') || name.startsWith('deepseek-v4')) return 1_048_576;
  if (
    name.startsWith('deepseek-chat') ||
    name.startsWith('deepseek-reasoner') ||
    name.startsWith('deepseek-v3') ||
    name.startsWith('deepseek-r1')
  ) return 131_072;
  if (name.startsWith('gpt-4.1')) return 1_048_576;
  if (name.startsWith('gpt-4o') || name.startsWith('gpt-4-turbo')) return 128_000;
  if (name.startsWith('o1') || name.startsWith('o3') || name.startsWith('o4')) return 200_000;
  if (name.startsWith('gpt-5') || name.startsWith('gpt-6')) return 400_000;
  if (name.startsWith('claude-')) {
    if (name.includes('[1m]') || name.includes('-1m')) return 1_000_000;
    if (
      name.startsWith('claude-3') ||
      name.startsWith('claude-4') ||
      name.startsWith('claude-sonnet') ||
      name.startsWith('claude-opus') ||
      name.startsWith('claude-haiku')
    ) return 200_000;
  }
  if (
    name.startsWith('gemini-1.5') ||
    name.startsWith('gemini-2') ||
    name.startsWith('gemini-3') ||
    name.startsWith('gemini-4')
  ) return 1_048_576;
  if (name.startsWith('qwen-long')) return 1_000_000;
  if (
    name.startsWith('qwen2.5') ||
    name.startsWith('qwen3') ||
    name.startsWith('qwen4') ||
    name.startsWith('qwen-plus') ||
    name.startsWith('qwen-max') ||
    name.startsWith('qwen-turbo')
  ) return 131_072;
  if (name.startsWith('glm-4') || name.startsWith('glm-5') || name.startsWith('kimi-k2')) return 131_072;
  if (name.startsWith('minimax-m')) return 204_800;
  return null;
}

/** Human-readable percentage: shows `<1%` for small non-zero usage instead of misleading `0%`. */
export function formatPercent(percent: number): string {
  if (percent <= 0) return '0%';
  if (percent < 1) return '<1%';
  return `${Math.round(percent)}%`;
}

/** SVG stroke fill length (0–100) with a minimum visible arc whenever usage is non-zero. */
export function ringProgress(percent: number | null): number {
  if (percent === null || percent <= 0) return 0;
  return Math.min(100, Math.max(percent, 3));
}

/** Compact token formatting matching the 3-in-1 popover (`93.6K`, `524K`, `1M`). */
export function compactTokens(count: number): string {
  const safe = Math.max(0, Math.round(count));
  if (safe >= 1_000_000) {
    const m = safe / 1_000_000;
    return `${(m >= 10 ? Math.round(m).toString() : m.toFixed(1).replace(/\.0$/, ''))}M`;
  }
  if (safe >= 100_000) return `${Math.round(safe / 1000)}K`;
  if (safe >= 1_000) return `${(safe / 1000).toFixed(1).replace(/\.0$/, '')}K`;
  return String(safe);
}

/** Thousands-separated exact token count (`40,647,651`). */
export function exactTokens(count: number): string {
  return Math.max(0, Math.round(count)).toLocaleString('en-US');
}

export interface ContextSegments {
  system: number;
  tools: number;
  messages: number;
}

/** Percentage widths (0–100, summing to at most 100) for the 3-color context bar. */
export function contextSegments(breakdown: ContextBreakdown | null | undefined, size: number | null): ContextSegments | null {
  if (!breakdown || size === null || size <= 0) return null;
  const sys = Math.max(0, breakdown.system_tokens);
  const tools = Math.max(0, breakdown.tools_tokens);
  const msg = Math.max(0, breakdown.messages_tokens);
  if (sys + tools + msg <= 0) return null;
  let s = (sys / size) * 100;
  let t = (tools / size) * 100;
  let m = (msg / size) * 100;
  const sum = s + t + m;
  if (sum > 100) {
    const scale = 100 / sum;
    s *= scale;
    t *= scale;
    m *= scale;
  }
  return { system: s, tools: t, messages: m };
}

export type DurationFormat =
  | { key: 'ai.quota.durationMs'; params: { ms: number } }
  | { key: 'ai.quota.durationSeconds'; params: { s: string } }
  | { key: 'ai.quota.durationMinutesSeconds'; params: { m: number; s: number } };

/** Formats a millisecond duration into structured i18n parts (`561 ms`, `23 秒`, `2 分 15 秒`). */
export function formatDurationParts(ms: number): DurationFormat {
  const safe = Math.max(0, ms);
  if (safe < 1000) return { key: 'ai.quota.durationMs', params: { ms: Math.round(safe) } };
  if (safe < 60_000) {
    const s = safe < 10_000 ? (safe / 1000).toFixed(1).replace(/\.0$/, '') : String(Math.round(safe / 1000));
    return { key: 'ai.quota.durationSeconds', params: { s } };
  }
  const totalSeconds = Math.round(safe / 1000);
  return {
    key: 'ai.quota.durationMinutesSeconds',
    params: { m: Math.floor(totalSeconds / 60), s: totalSeconds % 60 },
  };
}

export interface TokenTotals {
  total: number;
  input: number;
  uncachedInput: number;
  cachedRead: number;
  output: number;
  cacheHit: number | null;
}

/** Resolves cumulative token totals from `sessionStats`, falling back to single-request `stats` and `cache`. */
export function effectiveTokenTotals(
  sessionStats: SessionStats | null | undefined,
  stats: RequestStats | null | undefined,
  cache: CacheTotals | null | undefined,
): TokenTotals | null {
  if (sessionStats && (sessionStats.total_input_tokens > 0 || sessionStats.total_output_tokens > 0)) {
    const input = Math.max(0, sessionStats.total_input_tokens);
    const cachedRead = Math.min(input, Math.max(0, sessionStats.total_cached_tokens));
    const uncachedInput = Math.max(0, input - cachedRead);
    const output = Math.max(0, sessionStats.total_output_tokens);
    return {
      total: input + output,
      input,
      uncachedInput,
      cachedRead,
      output,
      cacheHit: cacheRate(cachedRead, input),
    };
  }
  if (!stats) return null;
  const input = Math.max(cache?.input ?? 0, stats.input_tokens ?? 0);
  const cachedRead = Math.min(input, Math.max(cache?.cached ?? 0, stats.cached_tokens ?? 0));
  const output = Math.max(0, stats.output_tokens ?? 0);
  if (input === 0 && output === 0) return null;
  return {
    total: input + output,
    input,
    uncachedInput: Math.max(0, input - cachedRead),
    cachedRead,
    output,
    cacheHit: cacheRate(cachedRead, input),
  };
}
