import type { PortEntry, ProcessEntry } from '../ipc';

export type ProcessSortKey = 'cpu' | 'mem' | 'pid' | 'name';
export type PortFilter = 'all' | 'listen' | 'established';

/** Maps each PID to its associated sockets, listening entries first. */
export function groupPortsByPid(ports: readonly PortEntry[]): Map<number, PortEntry[]> {
  const map = new Map<number, PortEntry[]>();
  for (const port of ports) {
    if (port.pid === null) continue;
    const list = map.get(port.pid) ?? [];
    list.push(port);
    map.set(port.pid, list);
  }
  return map;
}

/**
 * Filters processes by `query` (name, command line, user, PID, or bound port) and sorts by `sort`.
 */
export function filterAndSortProcesses(
  processes: readonly ProcessEntry[],
  query: string,
  sort: ProcessSortKey,
  portsByPid?: ReadonlyMap<number, PortEntry[]>,
): ProcessEntry[] {
  const needle = query.trim().toLowerCase();
  const matched = needle
    ? processes.filter((proc) => {
        if (
          proc.name.toLowerCase().includes(needle) ||
          proc.cmdline.toLowerCase().includes(needle) ||
          proc.user.toLowerCase().includes(needle) ||
          String(proc.pid).includes(needle)
        ) {
          return true;
        }
        const ports = portsByPid?.get(proc.pid);
        return ports?.some((port) => String(port.local_port).includes(needle)) ?? false;
      })
    : [...processes];

  return matched.sort((a, b) => {
    switch (sort) {
      case 'cpu':
        return b.cpu_percent - a.cpu_percent || b.rss_bytes - a.rss_bytes || a.pid - b.pid;
      case 'mem':
        return b.rss_bytes - a.rss_bytes || b.mem_percent - a.mem_percent || a.pid - b.pid;
      case 'pid':
        return a.pid - b.pid;
      case 'name':
        return a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }) || a.pid - b.pid;
    }
  });
}

export function isListeningState(state: string): boolean {
  const upper = state.toUpperCase();
  return upper === 'LISTEN' || upper === 'UNCONN' || upper === 'BOUND';
}

export function isEstablishedState(state: string): boolean {
  const upper = state.toUpperCase();
  return upper === 'ESTAB' || upper === 'ESTABLISHED';
}

/** Filters socket entries by state category and free-text query. */
export function filterPorts(ports: readonly PortEntry[], query: string, filter: PortFilter): PortEntry[] {
  const needle = query.trim().toLowerCase();
  return ports.filter((entry) => {
    if (filter === 'listen' && !isListeningState(entry.state)) return false;
    if (filter === 'established' && !isEstablishedState(entry.state)) return false;
    if (!needle) return true;
    const haystack = [
      entry.protocol,
      entry.local_addr,
      String(entry.local_port),
      entry.remote_addr ?? '',
      entry.remote_port !== null ? String(entry.remote_port) : '',
      entry.state,
      entry.pid !== null ? String(entry.pid) : '',
      entry.process_name ?? '',
    ]
      .join(' ')
      .toLowerCase();
    return haystack.includes(needle);
  });
}

/** Formats an address and port cleanly without double-bracketing IPv6 addresses. */
export function formatEndpoint(addr: string, port: number | null): string {
  const trimmed = addr.trim() || '*';
  const host = trimmed.includes(':') && !trimmed.startsWith('[') ? `[${trimmed}]` : trimmed;
  return port !== null ? `${host}:${port}` : host;
}

/** Formats CPU usage percentage compactly for list rows. */
export function formatCpuPercent(value: number): string {
  if (!Number.isFinite(value) || value < 0) return '0.0%';
  return value >= 100 ? `${Math.round(value)}%` : `${value.toFixed(1)}%`;
}

/** Distinct listening ports for a single process, sorted ascending, for compact badges. */
export function uniqueListeningPorts(ports: readonly PortEntry[] | undefined): PortEntry[] {
  if (!ports || ports.length === 0) return [];
  const seen = new Set<string>();
  const result: PortEntry[] = [];
  for (const port of ports) {
    if (!isListeningState(port.state)) continue;
    const key = `${port.protocol.startsWith('udp') ? 'udp' : 'tcp'}:${port.local_port}`;
    if (seen.has(key)) continue;
    seen.add(key);
    result.push(port);
  }
  return result.sort((a, b) => a.local_port - b.local_port);
}
