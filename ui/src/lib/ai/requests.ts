export interface PromptRequest {
  id: string;
  text: string;
}

export type BusySubmitMode = 'queue' | 'steer';

export interface SubmitDecision {
  action: 'send' | 'enqueue' | 'none';
  mode?: BusySubmitMode;
}

/** A retry retains the original request's identity and text. */
export function requestForSend(previous: PromptRequest | null, text: string, again: boolean, newId: () => string): PromptRequest {
  return again && previous ? previous : { id: newId(), text };
}

export function canSendPrompt(busy: boolean, starting: boolean): boolean {
  return !busy && !starting;
}

export function alternateBusyMode(mode: BusySubmitMode): BusySubmitMode {
  return mode === 'queue' ? 'steer' : 'queue';
}

/** Decides whether submitting the composer starts a new turn or enqueues into a running session. */
export function resolveComposerSubmit(params: {
  text: string;
  hasAgent: boolean;
  hasSession: boolean;
  busy: boolean;
  starting: boolean;
  defaultBusyMode: BusySubmitMode;
  overrideMode?: BusySubmitMode;
}): SubmitDecision {
  if (!params.text.trim() || !params.hasAgent || params.starting) {
    return { action: 'none' };
  }
  if (!params.busy) {
    return { action: 'send' };
  }
  if (!params.hasSession) {
    return { action: 'none' };
  }
  return {
    action: 'enqueue',
    mode: params.overrideMode ?? params.defaultBusyMode,
  };
}

/** Whether a keyboard event triggers the alternate busy submit mode (`Ctrl+Enter` / `Cmd+Enter` on desktop). */
export function isAlternateBusySubmitKey(
  event: { key: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; isComposing: boolean },
  coarse: boolean,
): boolean {
  if (coarse || event.isComposing || event.key !== 'Enter' || event.shiftKey) return false;
  return event.ctrlKey || event.metaKey;
}
