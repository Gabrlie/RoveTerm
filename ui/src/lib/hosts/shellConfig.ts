import type { EnvVar, HostShellConfig } from '../ipc';

export interface EncodingOption {
  value: string;
  label: string;
}

export const ENCODING_OPTIONS: readonly EncodingOption[] = [
  { value: 'utf-8', label: 'UTF-8' },
  { value: 'gb18030', label: 'GB18030 (GBK / 简体中文)' },
  { value: 'big5', label: 'Big5 (繁體中文)' },
  { value: 'shift_jis', label: 'Shift_JIS (日本語)' },
  { value: 'euc-jp', label: 'EUC-JP (日本語)' },
  { value: 'euc-kr', label: 'EUC-KR (한국어)' },
  { value: 'windows-1252', label: 'Windows-1252 (Western)' },
  { value: 'windows-1251', label: 'Windows-1251 (Cyrillic)' },
  { value: 'koi8-r', label: 'KOI8-R (Cyrillic)' },
];

export const MAX_ENV_VARS = 32;

const ENV_NAME_RE = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/;
const TMUX_NAME_RE = /^[A-Za-z0-9_-]{1,64}$/;

export interface ShellFormState {
  startupCommand: string;
  env: EnvVar[];
  envShellExport: boolean;
  encoding: string;
  tmuxEnabled: boolean;
  tmuxSession: string;
  tmuxWindow: string;
}

export type ShellValidationError =
  | { kind: 'env_name_empty' }
  | { kind: 'env_name_invalid'; name: string }
  | { kind: 'env_name_duplicate'; name: string }
  | { kind: 'env_limit' }
  | { kind: 'tmux_name_invalid'; value: string };

export function shellFormFromConfig(raw?: HostShellConfig | null): ShellFormState {
  return {
    startupCommand: raw?.startup_command ?? '',
    env: (raw?.env ?? []).map((entry) => ({ name: entry.name, value: entry.value })),
    envShellExport: raw?.env_shell_export ?? false,
    encoding: raw?.encoding || 'utf-8',
    tmuxEnabled: raw?.tmux.enabled ?? false,
    tmuxSession: raw?.tmux.session ?? '',
    tmuxWindow: raw?.tmux.window ?? '',
  };
}

export function hasCustomShell(state: ShellFormState): boolean {
  return (
    state.startupCommand.trim().length > 0 ||
    state.env.some((entry) => entry.name.trim().length > 0 || entry.value.length > 0) ||
    state.envShellExport ||
    (state.encoding !== '' && state.encoding.toLowerCase() !== 'utf-8') ||
    state.tmuxEnabled ||
    state.tmuxSession.trim().length > 0 ||
    state.tmuxWindow.trim().length > 0
  );
}

/** Validates and normalizes the form into a `HostShellConfig` ready for IPC. */
export function buildHostShellConfig(
  state: ShellFormState,
): { ok: true; config: HostShellConfig | undefined } | { ok: false; error: ShellValidationError } {
  const nonEmptyEnv: EnvVar[] = [];
  const seen = new Set<string>();
  for (const row of state.env) {
    const name = row.name.trim();
    const value = row.value;
    if (!name && !value) continue;
    if (!name) return { ok: false, error: { kind: 'env_name_empty' } };
    if (!ENV_NAME_RE.test(name)) return { ok: false, error: { kind: 'env_name_invalid', name } };
    if (seen.has(name)) return { ok: false, error: { kind: 'env_name_duplicate', name } };
    seen.add(name);
    nonEmptyEnv.push({ name, value });
  }
  if (nonEmptyEnv.length > MAX_ENV_VARS) {
    return { ok: false, error: { kind: 'env_limit' } };
  }

  const tmuxSession = state.tmuxSession.trim();
  const tmuxWindow = state.tmuxWindow.trim();
  if (tmuxSession && !TMUX_NAME_RE.test(tmuxSession)) {
    return { ok: false, error: { kind: 'tmux_name_invalid', value: tmuxSession } };
  }
  if (tmuxWindow && !TMUX_NAME_RE.test(tmuxWindow)) {
    return { ok: false, error: { kind: 'tmux_name_invalid', value: tmuxWindow } };
  }

  const startup = state.startupCommand.trim() || null;
  const encoding = (state.encoding.trim() || 'utf-8').toLowerCase();
  const envShellExport = nonEmptyEnv.length > 0 && state.envShellExport;
  const resolvedSession = state.tmuxEnabled && !tmuxSession ? 'main' : tmuxSession;
  const resolvedWindow = tmuxWindow || null;

  const isDefault =
    startup === null &&
    nonEmptyEnv.length === 0 &&
    !envShellExport &&
    encoding === 'utf-8' &&
    !state.tmuxEnabled &&
    resolvedSession === '' &&
    resolvedWindow === null;

  if (isDefault) return { ok: true, config: undefined };

  return {
    ok: true,
    config: {
      startup_command: startup,
      env: nonEmptyEnv,
      env_shell_export: envShellExport,
      encoding,
      tmux: {
        enabled: state.tmuxEnabled,
        session: resolvedSession,
        window: resolvedWindow,
      },
    },
  };
}
