import type { HostEntry } from '../ipc';

export interface HostGroupOption {
  name: string;
  count: number;
}

export interface HostGroupSection {
  group: string | null;
  hosts: HostEntry[];
}

function normalizeGroup(group: string | null | undefined): string | null {
  const trimmed = group?.trim() ?? '';
  return trimmed.length > 0 ? trimmed : null;
}

/** Unique non-empty host group names with host counts, sorted alphabetically. */
export function existingHostGroups(items: readonly Pick<HostEntry, 'group'>[]): HostGroupOption[] {
  const counts = new Map<string, number>();
  for (const item of items) {
    const name = normalizeGroup(item.group);
    if (!name) continue;
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  return [...counts.entries()]
    .sort(([a], [b]) => a.localeCompare(b, undefined, { sensitivity: 'base' }))
    .map(([name, count]) => ({ name, count }));
}

/** Filters group options case-insensitively by `input`. */
export function filterHostGroups(groups: readonly HostGroupOption[], input: string): HostGroupOption[] {
  const needle = input.trim().toLowerCase();
  if (!needle) return [...groups];
  return groups.filter((option) => option.name.toLowerCase().includes(needle));
}

/**
 * Filters hosts by `query` and groups them by `host.group`.
 *
 * Named groups come first in alphabetical order; ungrouped hosts follow in a `group: null`
 * section. Inside each group, recently connected hosts appear first, then alphabetically by name.
 */
export function groupHosts(items: readonly HostEntry[], query: string): HostGroupSection[] {
  const needle = query.trim().toLowerCase();
  const buckets = new Map<string | null, HostEntry[]>();

  for (const host of items) {
    if (needle) {
      const haystack = [host.name, host.hostname, host.username, host.group ?? '', ...host.tags]
        .join(' ')
        .toLowerCase();
      if (!haystack.includes(needle)) continue;
    }
    const key = normalizeGroup(host.group);
    const list = buckets.get(key) ?? [];
    list.push(host);
    buckets.set(key, list);
  }

  const sortHosts = (list: HostEntry[]) =>
    list.sort((a, b) => (b.last_connected_at ?? 0) - (a.last_connected_at ?? 0) || a.name.localeCompare(b.name));

  const named: HostGroupSection[] = [];
  let ungrouped: HostEntry[] | null = null;

  for (const [group, list] of buckets.entries()) {
    sortHosts(list);
    if (group === null) {
      ungrouped = list;
    } else {
      named.push({ group, hosts: list });
    }
  }

  named.sort((a, b) => (a.group ?? '').localeCompare(b.group ?? '', undefined, { sensitivity: 'base' }));

  if (ungrouped) {
    named.push({ group: null, hosts: ungrouped });
  }
  return named;
}

/** Whether any section represents a named group. */
export function hasNamedGroups(sections: readonly HostGroupSection[]): boolean {
  return sections.some((section) => section.group !== null);
}
