<script lang="ts">
  // Listening ports and active network sockets inspector with direct jump-to-process navigation.
  import Icon from '../ui/Icon.svelte';
  import IconButton from '../ui/IconButton.svelte';
  import { t } from '../i18n';
  import type { ProcessSnapshot } from '../ipc';
  import {
    filterPorts,
    formatEndpoint,
    isEstablishedState,
    isListeningState,
    type PortFilter,
  } from './processes';

  interface Props {
    snapshot: ProcessSnapshot | null;
    loading: boolean;
    error: string | null;
    paused: boolean;
    ontogglepause: () => void;
    onrefresh: () => void;
    onselectpid: (pid: number) => void;
  }

  let { snapshot, loading, error, paused, ontogglepause, onrefresh, onselectpid }: Props = $props();

  let query = $state('');
  let filter = $state<PortFilter>('listen');

  const FILTERS: readonly { key: PortFilter; label: 'ports.filter.all' | 'ports.filter.listen' | 'ports.filter.established' }[] = [
    { key: 'listen', label: 'ports.filter.listen' },
    { key: 'established', label: 'ports.filter.established' },
    { key: 'all', label: 'ports.filter.all' },
  ];

  const allPorts = $derived(snapshot?.ports ?? []);
  const filtered = $derived(filterPorts(allPorts, query, filter));
  const noteKey = $derived(
    snapshot?.ports_note === 'tool_unavailable'
      ? 'ports.noteUnavailable'
      : snapshot?.ports_note === 'partial_permissions'
        ? 'ports.notePermissions'
        : null,
  );
</script>

<div class="inspector">
  <div class="toolbar">
    <div class="search">
      <Icon name="search" size={13} />
      <input
        class="bare"
        bind:value={query}
        placeholder={t('ports.search')}
        aria-label={t('ports.search')}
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
      {#each FILTERS as item (item.key)}
        <button
          type="button"
          class="pill"
          class:active={filter === item.key}
          aria-pressed={filter === item.key}
          onclick={() => (filter = item.key)}
        >
          {t(item.label)}
        </button>
      {/each}
    </div>
    {#if snapshot}
      <span class="summary">
        {#if query.trim() || filter !== 'all'}
          {t('ports.filteredCount', { shown: filtered.length, total: allPorts.length })}
        {:else}
          {t('ports.count', { total: allPorts.length })}
        {/if}
        {#if paused}
          <span class="paused-tag">{t('process.paused')}</span>
        {/if}
      </span>
    {/if}
  </div>

  {#if noteKey}
    <div class="note" role="status">
      <Icon name="info" size={13} />
      <span>{t(noteKey)}</span>
    </div>
  {/if}

  {#if error && !snapshot}
    <p class="muted">{error}</p>
  {:else if loading && !snapshot}
    <div class="skeleton-list" aria-busy="true" aria-label={t('status.loading')}>
      {#each [0, 1, 2, 3, 4] as index (index)}
        <div class="card skeleton-card">
          <span class="skeleton" style:width="62%" style:height="14px"></span>
          <span class="skeleton" style:width="44%" style:height="11px"></span>
        </div>
      {/each}
    </div>
  {:else if filtered.length === 0}
    <p class="muted">{query.trim() || filter !== 'all' ? t('ports.noMatch') : t('ports.empty')}</p>
  {:else}
    <div class="list">
      {#each filtered as entry (`${entry.protocol}:${entry.local_addr}:${entry.local_port}:${entry.remote_addr ?? ''}:${entry.remote_port ?? ''}:${entry.state}:${entry.pid ?? ''}`)}
        {@const udp = entry.protocol.toLowerCase().startsWith('udp')}
        {@const listen = isListeningState(entry.state)}
        {@const estab = isEstablishedState(entry.state)}
        <div class="card row">
          <div class="line top">
            <span class="proto" class:udp>{entry.protocol.toUpperCase()}</span>
            <span class="endpoint mono" title={formatEndpoint(entry.local_addr, entry.local_port)}>
              {formatEndpoint(entry.local_addr, entry.local_port)}
            </span>
            <span class="state" class:listen class:estab>{entry.state}</span>
          </div>
          <div class="line sub">
            {#if entry.remote_addr && entry.remote_port !== null}
              <span class="remote mono" title={formatEndpoint(entry.remote_addr, entry.remote_port)}>
                → {formatEndpoint(entry.remote_addr, entry.remote_port)}
              </span>
            {:else}
              <span class="spacer"></span>
            {/if}
            {#if entry.pid !== null}
              {@const pid = entry.pid}
              <button
                type="button"
                class="proc-link"
                title={t('ports.jumpToProcess', { pid })}
                onclick={() => onselectpid(pid)}
              >
                <span class="proc-name">{entry.process_name || `PID ${pid}`}</span>
                <span class="proc-pid mono">#{pid}</span>
                <Icon name="chevron" size={11} />
              </button>
            {:else}
              <span class="unknown" title={t('ports.unknownProcess')}>—</span>
            {/if}
          </div>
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
  .note {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 7px 9px;
    border-radius: var(--radius-sm);
    background: var(--fill);
    color: var(--fg-muted);
    font-size: var(--text-caption);
    line-height: 1.4;
  }
  .note :global(svg) {
    flex: none;
    margin-top: 1px;
    color: var(--accent);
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
  }
  .skeleton-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px var(--space-3);
  }
  .row {
    display: flex;
    flex-direction: column;
    gap: 5px;
    padding: 8px 10px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .proto {
    flex: none;
    padding: 1px 5px;
    border-radius: var(--radius-xs);
    background: var(--accent-soft);
    color: var(--accent);
    font-family: var(--font-mono);
    font-size: 10.5px;
    font-weight: 600;
  }
  .proto.udp {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .endpoint {
    flex: 1;
    min-width: 0;
    color: var(--fg);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    flex: none;
    padding: 1px 6px;
    border-radius: var(--radius-pill);
    background: var(--fill);
    color: var(--fg-muted);
    font-size: 10.5px;
    font-weight: 600;
  }
  .state.listen {
    background: var(--success-soft);
    color: var(--success);
  }
  .state.estab {
    background: var(--accent-soft);
    color: var(--accent);
  }
  .sub {
    justify-content: space-between;
  }
  .remote {
    flex: 1;
    min-width: 0;
    color: var(--fg-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .spacer {
    flex: 1;
  }
  .proc-link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 72%;
    min-width: 0;
    height: 22px;
    padding: 0 6px;
    border: none;
    border-radius: var(--radius-sm);
    background: var(--fill);
    color: var(--fg);
    font: inherit;
    font-size: var(--text-caption);
    cursor: pointer;
    transition: background-color var(--dur-fast) var(--ease-out);
  }
  .proc-link:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }
  .proc-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .proc-pid {
    flex: none;
    color: var(--fg-muted);
  }
  .proc-link:hover .proc-pid {
    color: inherit;
  }
  .unknown {
    color: var(--fg-subtle);
    font-size: var(--text-caption);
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
    .row {
      padding: 10px 12px;
    }
    .proc-link {
      height: 28px;
      padding: 0 8px;
    }
  }
</style>
