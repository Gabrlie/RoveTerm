<script lang="ts">
  // Live process inspector for desktop right sidebar and mobile full-screen status view.
  import Icon from '../ui/Icon.svelte';
  import IconButton from '../ui/IconButton.svelte';
  import { formatSize } from '../files/format';
  import { t } from '../i18n';
  import type { KillSignal, ProcessEntry, ProcessSnapshot } from '../ipc';
  import { notify } from '../ui/toast.svelte';
  import {
    filterAndSortProcesses,
    formatCpuPercent,
    formatEndpoint,
    groupPortsByPid,
    uniqueListeningPorts,
    type ProcessSortKey,
  } from './processes';

  interface Props {
    snapshot: ProcessSnapshot | null;
    loading: boolean;
    error: string | null;
    paused: boolean;
    focusedPid: number | null;
    killingPid: number | null;
    ontogglepause: () => void;
    onrefresh: () => void;
    onkill: (proc: ProcessEntry, signal: KillSignal) => void;
    onclearfocus: () => void;
  }

  let {
    snapshot, loading, error, paused, focusedPid, killingPid,
    ontogglepause, onrefresh, onkill, onclearfocus,
  }: Props = $props();

  let query = $state('');
  let sort = $state<ProcessSortKey>('cpu');
  let expandedPid = $state<number | null>(null);
  let listEl = $state<HTMLDivElement>();

  const SORTS: readonly { key: ProcessSortKey; label: 'process.sort.cpu' | 'process.sort.mem' | 'process.sort.pid' | 'process.sort.name' }[] = [
    { key: 'cpu', label: 'process.sort.cpu' },
    { key: 'mem', label: 'process.sort.mem' },
    { key: 'pid', label: 'process.sort.pid' },
    { key: 'name', label: 'process.sort.name' },
  ];

  const portsByPid = $derived(groupPortsByPid(snapshot?.ports ?? []));
  const filtered = $derived(filterAndSortProcesses(snapshot?.processes ?? [], query, sort, portsByPid));
  const totalCount = $derived(snapshot?.total_processes ?? 0);

  $effect(() => {
    if (focusedPid === null) return;
    query = '';
    expandedPid = focusedPid;
    const pid = focusedPid;
    queueMicrotask(() => {
      const target = listEl?.querySelector<HTMLElement>(`[data-pid="${pid}"]`);
      target?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    });
  });

  function toggleExpand(pid: number): void {
    if (focusedPid === pid) onclearfocus();
    expandedPid = expandedPid === pid ? null : pid;
  }

  async function copyCommand(proc: ProcessEntry): Promise<void> {
    try {
      await navigator.clipboard.writeText(proc.cmdline || proc.name);
      notify(t('process.copied'), 'success');
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  }
</script>

<div class="inspector" bind:this={listEl}>
  <div class="toolbar">
    <div class="search">
      <Icon name="search" size={13} />
      <input
        class="bare"
        bind:value={query}
        placeholder={t('process.search')}
        aria-label={t('process.search')}
        spellcheck="false"
      />
      {#if query}
        <button type="button" class="clear" aria-label={t('ai.historyClearSearch')} onclick={() => (query = '')}>
          <Icon name="close" size={11} />
        </button>
      {/if}
    </div>
    <IconButton
      icon={paused ? 'play' : 'pause'}
      label={paused ? t('process.resume') : t('process.pause')}
      small
      active={paused}
      onclick={ontogglepause}
    />
    <IconButton icon="refresh" label={t('process.refresh')} small onclick={onrefresh} />
  </div>

  <div class="controls">
    <div class="pills" role="group">
      {#each SORTS as item (item.key)}
        <button
          type="button"
          class="pill"
          class:active={sort === item.key}
          aria-pressed={sort === item.key}
          onclick={() => (sort = item.key)}
        >
          {t(item.label)}
        </button>
      {/each}
    </div>
    {#if snapshot}
      <span class="summary">
        {#if query.trim()}
          {t('process.filteredCount', { shown: filtered.length, total: totalCount })}
        {:else}
          {t('process.count', { total: totalCount })}
        {/if}
        {#if paused}
          <span class="paused-tag">{t('process.paused')}</span>
        {/if}
      </span>
    {/if}
  </div>

  {#if error && !snapshot}
    <p class="muted">{error}</p>
  {:else if loading && !snapshot}
    <div class="skeleton-list" aria-busy="true" aria-label={t('status.loading')}>
      {#each [0, 1, 2, 3, 4, 5] as index (index)}
        <div class="card skeleton-card">
          <span class="skeleton" style:width="52%" style:height="14px"></span>
          <span class="skeleton" style:width="76%" style:height="11px"></span>
        </div>
      {/each}
    </div>
  {:else if filtered.length === 0}
    <p class="muted">{query.trim() ? t('process.noMatch') : t('process.empty')}</p>
  {:else}
    <div class="list">
      {#each filtered as proc (proc.pid)}
        {@const open = expandedPid === proc.pid}
        {@const focused = focusedPid === proc.pid}
        {@const allPorts = portsByPid.get(proc.pid) ?? []}
        {@const listenPorts = uniqueListeningPorts(allPorts)}
        <div class="card item" class:open class:focused data-pid={proc.pid}>
          <button
            type="button"
            class="item-head"
            aria-expanded={open}
            onclick={() => toggleExpand(proc.pid)}
          >
            <div class="line top">
              <span class="name" title={proc.cmdline || proc.name}>{proc.name}</span>
              {#if listenPorts.length > 0}
                <span class="port-tags">
                  {#each listenPorts.slice(0, 2) as p (`${p.protocol}:${p.local_port}`)}
                    <span class="port-tag">:{p.local_port}</span>
                  {/each}
                  {#if listenPorts.length > 2}
                    <span class="port-tag">+{listenPorts.length - 2}</span>
                  {/if}
                </span>
              {/if}
              <span class="metrics">
                <span class="metric cpu" class:warm={proc.cpu_percent >= 50 && proc.cpu_percent < 85} class:hot={proc.cpu_percent >= 85}>
                  {formatCpuPercent(proc.cpu_percent)}
                </span>
                <span class="metric mem">{formatSize(proc.rss_bytes)}</span>
              </span>
            </div>
            <div class="line sub">
              <span class="meta">
                <span class="mono">#{proc.pid}</span>
                {#if proc.user}<span>· {proc.user}</span>{/if}
                {#if proc.state}<span class="mono">· {proc.state}</span>{/if}
              </span>
              <span class="chev"><Icon name={open ? 'chevronDown' : 'chevron'} size={12} /></span>
            </div>
          </button>

          {#if open}
            <div class="drawer">
              <div class="cmd-box">
                <code class="cmd">{proc.cmdline || proc.name}</code>
                <IconButton icon="copy" label={t('process.copyCmd')} small onclick={() => void copyCommand(proc)} />
              </div>

              <dl class="facts">
                <div><dt>{t('process.ppid')}</dt><dd class="mono">{proc.ppid}</dd></div>
                <div><dt>{t('process.memPercent')}</dt><dd class="mono">{proc.mem_percent.toFixed(1)}%</dd></div>
                {#if proc.threads > 0}
                  <div><dt>{t('process.threads')}</dt><dd class="mono">{proc.threads}</dd></div>
                {/if}
                {#if proc.elapsed}
                  <div><dt>{t('process.elapsed')}</dt><dd class="mono">{proc.elapsed}</dd></div>
                {/if}
              </dl>

              {#if allPorts.length > 0}
                <div class="sockets">
                  <span class="sockets-label">{t('process.sockets')}</span>
                  <div class="socket-chips">
                    {#each allPorts.slice(0, 8) as sock (`${sock.protocol}:${sock.local_addr}:${sock.local_port}:${sock.remote_port ?? ''}:${sock.state}`)}
                      <span class="socket-chip mono">
                        {sock.protocol.toUpperCase()} {formatEndpoint(sock.local_addr, sock.local_port)}
                      </span>
                    {/each}
                  </div>
                </div>
              {/if}

              {#if proc.pid >= 2}
                <div class="actions">
                  <button
                    type="button"
                    class="secondary action-btn"
                    disabled={killingPid === proc.pid}
                    onclick={() => onkill(proc, 'term')}
                  >
                    {t('process.terminate')}
                  </button>
                  <button
                    type="button"
                    class="danger action-btn"
                    disabled={killingPid === proc.pid}
                    onclick={() => onkill(proc, 'kill')}
                  >
                    {t('process.forceKill')}
                  </button>
                </div>
              {/if}
            </div>
          {/if}
        </div>
      {/each}
    </div>
    {#if error}<p class="muted">{error}</p>{/if}
  {/if}
</div>

<style>
  .inspector {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .search {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: var(--space-1);
    height: var(--control-height);
    padding: 0 var(--space-2);
    border-radius: var(--radius-sm);
    background: var(--fill);
    color: var(--fg-muted);
  }
  .search:focus-within {
    background: var(--surface);
    box-shadow:
      0 0 0 1px color-mix(in srgb, var(--accent) 70%, transparent),
      var(--focus-ring);
  }
  .search input {
    flex: 1;
    min-width: 0;
    color: var(--fg);
    font-size: var(--text-footnote);
    outline: none;
  }
  .clear {
    display: inline-flex;
    flex: none;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    min-width: 0;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: var(--fill-pressed);
    color: var(--fg-muted);
    cursor: pointer;
  }
  .controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .pills {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 2px;
    border-radius: var(--radius-sm);
    background: var(--fill);
  }
  .pill {
    min-width: 0;
    height: 22px;
    padding: 0 7px;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--fg-muted);
    font: inherit;
    font-size: var(--text-caption);
    font-weight: 500;
    cursor: pointer;
    transition: background-color var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .pill:hover {
    color: var(--fg);
  }
  .pill.active {
    background: var(--surface-raised);
    color: var(--fg);
    box-shadow: 0 0 0 0.5px var(--separator), var(--shadow-sm);
  }
  .summary {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--fg-muted);
    font-size: var(--text-caption);
    font-variant-numeric: tabular-nums;
  }
  .paused-tag {
    padding: 0 5px;
    border-radius: var(--radius-pill);
    background: var(--warning-soft);
    color: var(--warning);
    font-weight: 600;
  }
  .list,
  .skeleton-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .card {
    border-radius: var(--radius-md);
    background: var(--surface-raised);
    box-shadow: 0 0 0 0.5px var(--separator), var(--shadow-sm);
    overflow: hidden;
  }
  .card.focused {
    box-shadow: 0 0 0 1.5px var(--accent), var(--shadow-sm);
  }
  .skeleton-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px var(--space-3);
  }
  .item-head {
    display: flex;
    flex-direction: column;
    gap: 3px;
    width: 100%;
    min-width: 0;
    height: auto;
    padding: 8px 10px;
    border: none;
    border-radius: 0;
    background: transparent;
    color: var(--fg);
    font: inherit;
    text-align: left;
    cursor: pointer;
    transition: background-color var(--dur-fast) var(--ease-out);
  }
  .item-head:hover {
    background: var(--fill-hover);
  }
  .line {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    width: 100%;
  }
  .name {
    flex: 1;
    min-width: 0;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .port-tags {
    display: inline-flex;
    flex: none;
    gap: 3px;
  }
  .port-tag {
    padding: 0 4px;
    border-radius: var(--radius-xs);
    background: var(--accent-soft);
    color: var(--accent);
    font-family: var(--font-mono);
    font-size: 10.5px;
    font-weight: 600;
  }
  .metrics {
    display: inline-flex;
    flex: none;
    align-items: baseline;
    gap: 8px;
    margin-left: auto;
    font-family: var(--font-mono);
    font-size: var(--text-caption);
    font-variant-numeric: tabular-nums;
  }
  .cpu {
    color: var(--accent);
    font-weight: 600;
  }
  .cpu.warm {
    color: var(--warning);
  }
  .cpu.hot {
    color: var(--danger);
  }
  .mem {
    color: var(--fg-muted);
  }
  .sub {
    color: var(--fg-muted);
    font-size: var(--text-caption);
  }
  .meta {
    display: flex;
    flex: 1;
    gap: 4px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chev {
    display: inline-flex;
    flex: none;
    color: var(--fg-subtle);
  }
  .drawer {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px 10px 10px;
    border-top: 0.5px solid var(--separator);
    background: color-mix(in srgb, var(--fill) 55%, transparent);
  }
  .cmd-box {
    display: flex;
    align-items: flex-start;
    gap: 4px;
    padding: 6px 8px;
    border-radius: var(--radius-sm);
    background: var(--surface);
    box-shadow: 0 0 0 0.5px var(--separator);
  }
  .cmd {
    flex: 1;
    min-width: 0;
    color: var(--fg);
    font-family: var(--font-mono);
    font-size: var(--text-caption);
    line-height: 1.4;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 5.8em;
    overflow-y: auto;
  }
  .facts {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px 10px;
    margin: 0;
  }
  .facts dt {
    color: var(--fg-muted);
    font-size: var(--text-caption);
  }
  .facts dd {
    margin: 0;
    color: var(--fg);
  }
  .sockets {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .sockets-label {
    color: var(--fg-muted);
    font-size: var(--text-caption);
  }
  .socket-chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .socket-chip {
    padding: 2px 6px;
    border-radius: var(--radius-xs);
    background: var(--fill);
    color: var(--fg);
    font-size: 11px;
  }
  .actions {
    display: flex;
    gap: 6px;
    justify-content: flex-end;
    padding-top: 2px;
  }
  .action-btn {
    min-width: 0;
    height: 26px;
    padding: 0 10px;
    font-size: var(--text-caption);
  }
  .action-btn.danger {
    border: none;
    border-radius: var(--radius-sm);
    background: var(--danger);
    color: #fff;
    font-weight: 500;
    cursor: pointer;
  }
  .action-btn.danger:hover:not(:disabled) {
    filter: brightness(1.06);
  }
  .action-btn.danger:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--text-caption);
  }
  .muted {
    margin: 0;
    padding: var(--space-2) 0;
    color: var(--fg-muted);
    text-align: center;
  }
  @media (max-width: 767px) {
    .pill {
      height: 28px;
      padding: 0 10px;
      font-size: calc(12.5px * var(--ui-scale));
    }
    .item-head {
      padding: 11px 12px;
      gap: 4px;
    }
    .action-btn {
      height: 34px;
      padding: 0 12px;
      font-size: calc(12.5px * var(--ui-scale));
    }
  }
</style>
