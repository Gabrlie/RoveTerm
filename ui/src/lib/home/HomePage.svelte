<script lang="ts">
  // The home tab: saved hosts as cards, most recently connected first, plus the ways to start
  // something new.
  import { SvelteSet } from 'svelte/reactivity';
  import HostIcon from '../hosts/HostIcon.svelte';
  import { groupHosts, hasNamedGroups } from '../hosts/grouping';
  import Icon from '../ui/Icon.svelte';
  import IconButton from '../ui/IconButton.svelte';
  import { hosts } from '../hosts/hosts.svelte';
  import { forwardStatuses } from '../forwards/forwards.svelte';
  import { t } from '../i18n';
  import type { AiRecord, AiSessionSummary, HostEntry } from '../ipc';
  import FleetHome from '../fleet/FleetHome.svelte';
  import ContextMenu, { type MenuItem } from '../ui/ContextMenu.svelte';
  import { hostMenuItems } from '../hosts/hostMenu';
  import { hostAddress, hostSubtitle } from '../hosts/route';
  import { actions, isActionAvailable, type ActionId } from '../actions';
  import { capabilities } from '../platform';
  import { tailscale } from '../tailscale/tailscale.svelte';
  import { findConversionCandidates } from '../tailscale/matching';
  import { notify } from '../ui/toast.svelte';
  import { errorText } from '../i18n';

  interface Props {
    onconnect: (host: HostEntry) => void;
    onfiles: (host: HostEntry) => void;
    onforwards: (host: HostEntry) => void;
    onedit: (host: HostEntry | null) => void;
    onquick: () => void;
    onlocal: () => void;
    onnotice: (message: string) => void;
    /** Runs an action from the empty-space menu. */
    onaction: (id: ActionId) => void;
    /** Opens the fleet lead's tab, sending `text` when given. */
    onfleet: (text: string | null) => void;
    /** Continues an earlier conversation with the fleet lead. */
    onfleetresume: (summary: AiSessionSummary, records: AiRecord[]) => void;
  }

  let { onconnect, onfiles, onforwards, onedit, onquick, onlocal, onnotice, onaction, onfleet, onfleetresume }: Props = $props();
  let query = $state('');
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const collapsedGroups = new SvelteSet<string>();

  function toggleGroup(key: string): void {
    if (collapsedGroups.has(key)) collapsedGroups.delete(key);
    else collapsedGroups.add(key);
  }

  /** Actions offered when right-clicking empty space. */
  const PAGE_ACTIONS = (['host.new', 'host.quickConnect', 'host.import', 'tab.newLocal'] satisfies ActionId[])
    .filter((id) => isActionAvailable(id));
  const conversionCandidates = $derived(tailscale.connected ? findConversionCandidates(hosts.items, tailscale.peers, tailscale.dismissed) : []);
  const firstConversionCandidate = $derived(conversionCandidates[0] ?? null);

  async function convert(candidate: (typeof conversionCandidates)[number]): Promise<void> {
    try {
      await tailscale.convertHost(candidate.host, candidate.peer);
      notify(t('tailscale.converted', { name: candidate.host.name }), 'success');
    } catch (error) {
      onnotice(errorText(error));
    }
  }

  async function convertAll(): Promise<void> {
    let converted = 0;
    for (const candidate of conversionCandidates) {
      try {
        await tailscale.convertHost(candidate.host, candidate.peer);
        converted += 1;
      } catch (error) {
        onnotice(errorText(error));
      }
    }
    if (converted) notify(t('tailscale.convertedCount', { count: converted }), 'success');
  }

  function dismissAll(): void {
    for (const candidate of conversionCandidates) tailscale.dismissCandidate(candidate.host.id, candidate.peer.id);
  }

  function hostMenu(event: MouseEvent, host: HostEntry): void {
    event.preventDefault();
    event.stopPropagation();
    menu = { x: event.clientX, y: event.clientY, items: hostMenuItems(host, { onconnect, onfiles, onforwards, onedit, onnotice }) };
  }

  function pageMenu(event: MouseEvent): void {
    event.preventDefault();
    const items = PAGE_ACTIONS.flatMap((id) => {
      const action = actions.find((candidate) => candidate.id === id);
      return action ? [{ label: t(action.label), onselect: () => onaction(id) }] : [];
    });
    menu = { x: event.clientX, y: event.clientY, items };
  }

  /** Hosts matching `query`, grouped by `group`, recently connected first within each group. */
  const sections = $derived(groupHosts(hosts.items, query));
  const groupedView = $derived(hasNamedGroups(sections));
  const searching = $derived(query.trim().length > 0);

  /** "3 minutes ago"-style text, or a "never connected" note. */
  function lastSeen(host: HostEntry): string {
    if (!host.last_connected_at) return t('home.never');
    const minutes = Math.round((Date.now() - host.last_connected_at) / 60_000);
    if (minutes < 1) return t('home.justNow');
    if (minutes < 60) return t('home.minutesAgo', { n: minutes });
    const hours = Math.round(minutes / 60);
    if (hours < 24) return t('home.hoursAgo', { n: hours });
    return t('home.daysAgo', { n: Math.round(hours / 24) });
  }
</script>

<div class="home" role="presentation" oncontextmenu={pageMenu}>
  <header>
    <div class="search">
      <Icon name="search" size={15} />
      <input class="bare" bind:value={query} placeholder={t('host.search')} spellcheck="false" />
    </div>
    <button type="button" class="secondary action" onclick={onquick}><Icon name="quickConnect" size={15} />{t('action.host.quickConnect')}</button>
    <button type="button" class="secondary action" onclick={() => onedit(null)}><Icon name="add" size={15} />{t('host.new')}</button>
    {#if capabilities.localPty}
      <button type="button" class="secondary action" onclick={onlocal}><Icon name="terminal" size={15} />{t('action.tab.newLocal')}</button>
    {/if}
  </header>

  {#if hosts.items.length > 0}
    <FleetHome onopen={onfleet} onresume={onfleetresume} onschedules={() => onaction('fleet.schedules')} />
  {/if}

  {#if hosts.items.length === 0}
    <div class="empty">
      <div class="empty-mark"><Icon name="server" size={28} /></div>
      <p>{t('home.empty')}</p>
      <button type="button" class="primary" onclick={() => onedit(null)}>{t('host.new')}</button>
    </div>
  {:else}
    {#if conversionCandidates.length > 0}
      <section class="conversion-banner" aria-label={t('tailscale.matches')}>
        <div class="conversion-heading">
          <div class="conversion-copy">
            <strong>{t('tailscale.conversionTitle')}</strong>
            {#if conversionCandidates.length === 1}
              {@const candidate = firstConversionCandidate!}
              <span>{t('tailscale.conversionSingle', { host: candidate.host.name, hostname: candidate.host.hostname, peer: candidate.peer.name || candidate.peer.dns_name })}</span>
            {:else}
              <span>{t('tailscale.conversionCount', { count: conversionCandidates.length, names: conversionCandidates.slice(0, 3).map(({ host }) => host.name).join(', ') })}</span>
            {/if}
          </div>
          {#if conversionCandidates.length === 1}
            {@const candidate = firstConversionCandidate!}
            <button type="button" class="primary" onclick={() => void convert(candidate)}>{t('tailscale.convertHost')}</button>
            <button type="button" class="secondary" onclick={() => tailscale.dismissCandidate(candidate.host.id, candidate.peer.id)}>{t('tailscale.ignore')}</button>
          {:else}
            <button type="button" class="primary" onclick={() => void convertAll()}>{t('tailscale.convertAll')}</button>
            <button type="button" class="secondary" onclick={dismissAll}>{t('tailscale.dismissAll')}</button>
          {/if}
        </div>
        {#if conversionCandidates.length > 1}
          <details class="conversion-details">
            <summary>{t('tailscale.matches')} · {conversionCandidates.length}</summary>
            {#each conversionCandidates as candidate (candidate.host.id)}
              <div class="conversion-row">
                <span>{candidate.host.name} · {candidate.host.hostname} → {candidate.peer.name || candidate.peer.dns_name}</span>
                <button type="button" class="secondary" onclick={() => void convert(candidate)}>{t('tailscale.convert')}</button>
                <button type="button" class="secondary" onclick={() => tailscale.dismissCandidate(candidate.host.id, candidate.peer.id)}>{t('tailscale.ignore')}</button>
              </div>
            {/each}
          </details>
        {/if}
      </section>
    {/if}
    {#snippet hostCard(host: HostEntry)}
      <div
        class="card"
        role="button"
        tabindex="0"
        onclick={() => onconnect(host)}
        onkeydown={(event) => event.target === event.currentTarget && event.key === 'Enter' && onconnect(host)}
        oncontextmenu={(event) => hostMenu(event, host)}
        title={hostAddress(host)}
      >
        <HostIcon os={host.os} size={28} />
        <div class="text">
          <span class="name">
            <span class="label">{host.name}</span>
            {#if forwardStatuses.running(host.id) > 0}<span class="forwarding"><Icon name="forwards" size={11} />{forwardStatuses.running(host.id)}</span>{/if}
          </span>
          <span class="address">{hostSubtitle(host)}<span class="seen">{` · ${lastSeen(host)}`}</span></span>
        </div>
        <div class="actions">
          <IconButton
            icon="files"
            label={t('host.openFiles')}
            small
            onclick={(event) => {
              event.stopPropagation();
              onfiles(host);
            }}
          />
          <IconButton
            icon="edit"
            label={t('host.edit')}
            small
            onclick={(event) => {
              event.stopPropagation();
              onedit(host);
            }}
          />
        </div>
        <div class="touch-actions">
          <IconButton icon="more" label={t('host.more')} onclick={(event) => hostMenu(event, host)} />
        </div>
      </div>
    {/snippet}

    {#if sections.length === 0}
      <h2 class="section-label">{t('home.hosts')}</h2>
      <div class="grid">
        <p class="muted">{t('host.noMatch')}</p>
      </div>
    {:else if groupedView}
      <div class="groups">
        {#each sections as section (section.group ?? '__ungrouped__')}
          {@const key = section.group ?? '__ungrouped__'}
          {@const collapsed = !searching && collapsedGroups.has(key)}
          <section class="group-section">
            <button
              type="button"
              class="group-toggle"
              aria-expanded={!collapsed}
              onclick={() => toggleGroup(key)}
            >
              <Icon name={collapsed ? 'chevron' : 'chevronDown'} size={13} />
              <span class="group-title">{section.group ?? t('host.ungrouped')}</span>
              <span class="group-count">{section.hosts.length}</span>
            </button>
            {#if !collapsed}
              <div class="grid">
                {#each section.hosts as host (host.id)}
                  {@render hostCard(host)}
                {/each}
              </div>
            {/if}
          </section>
        {/each}
      </div>
    {:else}
      <h2 class="section-label">{t('home.hosts')}</h2>
      <div class="grid">
        {#each sections[0]?.hosts ?? [] as host (host.id)}
          {@render hostCard(host)}
        {/each}
      </div>
    {/if}
  {/if}
</div>

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onclose={() => (menu = null)} />
{/if}

<style>
  .home {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    padding: var(--space-6) var(--space-6) var(--space-5);
    background: var(--surface);
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    max-width: 1100px;
    margin: 0 auto var(--space-5);
  }
  .search {
    flex: 1 1 260px;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    height: 34px;
    padding: 0 var(--space-3);
    border-radius: var(--radius-md);
    background: var(--fill);
    color: var(--fg-muted);
    transition: box-shadow var(--dur-fast) var(--ease-out);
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
    outline: none;
  }
  .action {
    height: 34px;
    min-width: 0;
    padding: 0 var(--space-3);
    border-radius: var(--radius-md);
  }
  .action :global(svg) {
    color: var(--accent);
  }
  h2 {
    max-width: 1100px;
    margin: 0 auto var(--space-3);
  }
  .groups {
    display: flex;
    flex-direction: column;
    gap: var(--space-5);
    max-width: 1100px;
    margin: 0 auto;
  }
  .group-section {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
  .group-toggle {
    display: inline-flex;
    align-items: center;
    align-self: flex-start;
    gap: var(--space-1);
    min-width: 0;
    max-width: 100%;
    height: auto;
    padding: 2px var(--space-2) 2px 2px;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--fg-muted);
    font: inherit;
    font-size: var(--text-footnote);
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .group-toggle:hover {
    background: var(--fill-hover);
    color: var(--fg);
  }
  .group-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .group-count {
    flex: none;
    padding: 0 6px;
    border-radius: var(--radius-pill);
    background: var(--fill);
    color: var(--fg-subtle);
    font-size: var(--text-caption);
    font-weight: 500;
    font-variant-numeric: tabular-nums;
  }
  .conversion-banner {
    max-width: 1100px;
    margin: 0 auto var(--space-4);
    padding: var(--space-3);
    border-radius: var(--radius-md);
    background: var(--accent-soft);
    box-shadow: 0 0 0 0.5px var(--separator);
  }
  .conversion-heading { display: flex; align-items: center; gap: var(--space-2); flex-wrap: wrap; }
  .conversion-copy { display: flex; flex: 1 1 280px; flex-direction: column; gap: var(--space-1); min-width: 0; }
  .conversion-copy span, .conversion-row span { color: var(--fg-muted); font-size: var(--text-footnote); overflow-wrap: anywhere; }
  .conversion-details { margin-top: var(--space-2); padding-top: var(--space-2); border-top: 1px solid var(--separator); }
  .conversion-details summary { color: var(--fg-muted); font-size: var(--text-footnote); cursor: pointer; }
  .conversion-row { display: flex; align-items: center; gap: var(--space-2); padding-top: var(--space-2); }
  .conversion-row span { flex: 1; min-width: 0; }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: var(--space-2);
    width: 100%;
    max-width: 1100px;
    margin: 0 auto;
  }
  .card {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-height: 48px;
    padding: var(--space-2) var(--space-3);
    border-radius: var(--radius-md);
    background: var(--surface-raised);
    box-shadow:
      0 0 0 0.5px var(--separator),
      var(--shadow-sm);
    cursor: default;
    outline: none;
    transition:
      transform var(--dur) var(--ease),
      box-shadow var(--dur) var(--ease);
  }
  .card:hover {
    transform: translateY(-1px);
    box-shadow:
      0 0 0 0.5px var(--separator),
      var(--shadow-md);
  }
  .card:active {
    transform: translateY(0) scale(0.99);
  }
  .card:focus-visible {
    box-shadow:
      0 0 0 0.5px var(--separator),
      var(--focus-ring);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .name {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    min-width: 0;
    color: var(--fg);
    font-weight: 600;
  }
  .name :global(svg) {
    flex: none;
    color: var(--fg-muted);
  }
  .label,
  .address {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .address,
  .seen,
  .muted {
    color: var(--fg-muted);
    font-size: var(--text-footnote);
  }
  .seen {
    color: var(--fg-subtle);
  }
  .forwarding {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 0 5px;
    border-radius: var(--radius-pill);
    background: var(--accent-soft);
    color: var(--accent);
    font-size: var(--text-caption);
  }
  .forwarding :global(svg) {
    color: inherit;
  }
  .actions {
    position: absolute;
    top: 50%;
    right: var(--space-2);
    transform: translateY(-50%);
    display: flex;
    gap: 2px;
    padding-left: var(--space-3);
    /* Covers the end of the text it sits over. */
    background: linear-gradient(to right, transparent, var(--surface-raised) var(--space-3));
    opacity: 0;
    transition: opacity var(--dur-fast) var(--ease-out);
  }
  .card:hover .actions,
  .card:focus-within .actions {
    opacity: 1;
  }
  .touch-actions {
    display: none;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-3);
    margin-top: 14vh;
    color: var(--fg-muted);
  }
  .empty p {
    margin: 0 0 var(--space-2);
  }
  .empty-mark {
    display: grid;
    place-items: center;
    width: 64px;
    height: 64px;
    border-radius: 18px;
    background: linear-gradient(to bottom, color-mix(in srgb, var(--accent) 80%, #fff), var(--accent));
    box-shadow: var(--shadow-md);
    color: var(--accent-fg);
  }
  @media (max-width: 767px) {
    .home {
      padding: var(--space-3);
    }
    .search {
      flex-basis: 100%;
      min-width: 0;
    }
    .action {
      max-width: 100%;
      height: auto;
      min-height: var(--control-height);
      white-space: normal;
    }
    .grid {
      grid-template-columns: repeat(auto-fill, minmax(min(220px, 100%), 1fr));
    }
    .conversion-heading {
      flex-wrap: wrap;
    }
  }
  @media (pointer: coarse) {
    .actions {
      display: none;
    }
    .touch-actions {
      display: flex;
      flex: none;
    }
    .search,
    .action {
      min-height: var(--control-height);
    }
  }
</style>
