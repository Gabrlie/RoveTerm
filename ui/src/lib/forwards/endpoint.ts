// Pure endpoint helpers for active port forwarding rules (copyable address & browser support).
import type { ForwardSpec, ForwardStatus } from '../ipc';

function connectableHost(bindHost: string): string {
  const trimmed = bindHost.trim().replace(/^\[/, '').replace(/\]$/, '');
  const lower = trimmed.toLowerCase();
  const host =
    lower === '' || lower === '0.0.0.0'
      ? '127.0.0.1'
      : lower === '::' || lower === '0:0:0:0:0:0:0:0'
        ? '::1'
        : trimmed;
  return host.includes(':') ? `[${host}]` : host;
}

function rawHostPort(host: string, port: number): string {
  const trimmed = host.trim().replace(/^\[/, '').replace(/\]$/, '');
  return trimmed.includes(':') ? `[${trimmed}]:${port}` : `${trimmed}:${port}`;
}

/** Whether a running rule can be opened directly in this device's browser. */
export function canOpenInBrowser(spec: ForwardSpec, status: ForwardStatus | null): boolean {
  return status?.state === 'running' && status.bound_port > 0 && spec.kind === 'local';
}

/** Endpoint text copied to the clipboard for a running rule. */
export function copyableAddress(spec: ForwardSpec, status: ForwardStatus): string {
  const port = status.bound_port || spec.bind_port;
  if (spec.kind === 'local') {
    return `${connectableHost(spec.bind_host)}:${port}`;
  }
  if (spec.kind === 'dynamic') {
    return `socks5://${connectableHost(spec.bind_host)}:${port}`;
  }
  return rawHostPort(spec.bind_host, port);
}
