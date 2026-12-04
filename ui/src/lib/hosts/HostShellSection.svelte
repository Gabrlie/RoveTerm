<script lang="ts">
  // Collapsible per-host terminal & connection options inside HostEditor: startup command
  // (with snippet picker), environment variables, character encoding, and direct tmux target.
  import Icon from '../ui/Icon.svelte';
  import IconButton from '../ui/IconButton.svelte';
  import Select from '../ui/Select.svelte';
  import Switch from '../ui/Switch.svelte';
  import { snippetList, type Snippet } from '../ipc';
  import { t } from '../i18n';
  import { ENCODING_OPTIONS, MAX_ENV_VARS, hasCustomShell, type ShellFormState } from './shellConfig';

  interface Props {
    shell: ShellFormState;
  }

  let { shell = $bindable() }: Props = $props();

  // svelte-ignore state_referenced_locally
  let expanded = $state(hasCustomShell(shell));
  let snippets = $state<Snippet[]>([]);
  let snippetsLoaded = $state(false);
  let snippetPickerOpen = $state(false);
  let snippetButton = $state<HTMLButtonElement>();
  let snippetPos = $state({ left: 0, top: 0, width: 240, above: false });
  const snippetMenuId = `snippet-picker-${Math.random().toString(36).slice(2, 10)}`;

  const encodingOptions = ENCODING_OPTIONS.map((option) => ({ value: option.value, label: option.label }));
  const envCount = $derived(shell.env.filter((entry) => entry.name.trim().length > 0).length);
  const summaryBadges = $derived.by(() => {
    const badges: string[] = [];
    if (shell.startupCommand.trim()) badges.push(t('host.shell.badgeStartup'));
    if (envCount > 0) badges.push(t('host.shell.badgeEnv', { n: envCount }));
    if (shell.encoding && shell.encoding.toLowerCase() !== 'utf-8') {
      badges.push(shell.encoding.toUpperCase());
    }
    if (shell.tmuxEnabled) {
      const session = shell.tmuxSession.trim() || 'main';
      const win = shell.tmuxWindow.trim();
      badges.push(t('host.shell.badgeTmux', { target: win ? `${session}:${win}` : session }));
    }
    return badges;
  });

  async function ensureSnippets(): Promise<void> {
    if (snippetsLoaded) return;
    snippetsLoaded = true;
    try {
      snippets = await snippetList();
    } catch {
      snippets = [];
    }
  }

  $effect(() => {
    if (expanded) void ensureSnippets();
  });

  function addEnvVar(): void {
    if (shell.env.length >= MAX_ENV_VARS) return;
    shell.env = [...shell.env, { name: '', value: '' }];
  }

  function removeEnvVar(index: number): void {
    shell.env = shell.env.filter((_, i) => i !== index);
    if (shell.env.length === 0) shell.envShellExport = false;
  }

  async function toggleSnippetPicker(): Promise<void> {
    if (snippetPickerOpen) {
      snippetPickerOpen = false;
      return;
    }
    await ensureSnippets();
    if (!snippetButton) return;
    const rect = snippetButton.getBoundingClientRect();
    const width = Math.max(240, Math.min(340, window.innerWidth - 32));
    const left = Math.max(16, Math.min(rect.right - width, window.innerWidth - width - 16));
    const estHeight = Math.min(Math.max(snippets.length, 1) * 44 + 12, 240);
    const above = rect.bottom + estHeight > window.innerHeight && rect.top > estHeight;
    snippetPos = { left, top: above ? rect.top - 4 : rect.bottom + 4, width, above };
    snippetPickerOpen = true;
  }

  function applySnippet(snippet: Snippet): void {
    shell.startupCommand = snippet.command;
    snippetPickerOpen = false;
  }

  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }

  function onWindowPointerDown(event: PointerEvent): void {
    if (!snippetPickerOpen) return;
    const target = event.target as Node;
    if (snippetButton?.contains(target) || document.getElementById(snippetMenuId)?.contains(target)) return;
    snippetPickerOpen = false;
  }

  function onWindowKeydown(event: KeyboardEvent): void {
    if (snippetPickerOpen && event.key === 'Escape') {
      event.stopPropagation();
      event.preventDefault();
      snippetPickerOpen = false;
    }
  }
</script>

<svelte:window
  onpointerdowncapture={onWindowPointerDown}
  onkeydowncapture={onWindowKeydown}
  onresize={() => (snippetPickerOpen = false)}
/>

<section class="shell-card" class:expanded>
  <button
    type="button"
    class="section-toggle"
    aria-expanded={expanded}
    onclick={() => (expanded = !expanded)}
  >
    <span class="title">
      <Icon name="terminal" size={14} />
      <span>{t('host.shell.title')}</span>
    </span>
    {#if !expanded && summaryBadges.length > 0}
      <span class="badges">
        {#each summaryBadges as badge (badge)}
          <span class="badge">{badge}</span>
        {/each}
      </span>
    {/if}
    <span class="chevron"><Icon name={expanded ? 'chevronDown' : 'chevron'} size={14} /></span>
  </button>

  {#if expanded}
    <div class="body">
      <div class="field">
        <div class="field-head">
          <label for="host-startup-cmd">{t('host.shell.startup')}</label>
          <button
            bind:this={snippetButton}
            type="button"
            class="inline-action"
            aria-haspopup="listbox"
            aria-expanded={snippetPickerOpen}
            onclick={() => void toggleSnippetPicker()}
          >
            <Icon name="snippets" size={12} />
            <span>{t('host.shell.fromSnippet')}</span>
          </button>
        </div>
        <textarea
          id="host-startup-cmd"
          class="mono"
          rows="2"
          bind:value={shell.startupCommand}
          placeholder={t('host.shell.startupPlaceholder')}
          spellcheck="false"
        ></textarea>
      </div>

      <div class="field">
        <div class="field-head">
          <span class="field-label">{t('host.shell.env')}</span>
          <button
            type="button"
            class="inline-action"
            disabled={shell.env.length >= MAX_ENV_VARS}
            onclick={addEnvVar}
          >
            <Icon name="add" size={12} />
            <span>{t('host.shell.envAdd')}</span>
          </button>
        </div>
        {#if shell.env.length > 0}
          <div class="env-list">
            {#each shell.env as entry, index (index)}
              <div class="env-row">
                <input
                  class="env-name mono"
                  bind:value={entry.name}
                  placeholder={t('host.shell.envName')}
                  aria-label={t('host.shell.envName')}
                  autocomplete="off"
                  spellcheck="false"
                />
                <span class="eq" aria-hidden="true">=</span>
                <input
                  class="env-value mono"
                  bind:value={entry.value}
                  placeholder={t('host.shell.envValue')}
                  aria-label={t('host.shell.envValue')}
                  autocomplete="off"
                  spellcheck="false"
                />
                <IconButton
                  icon="close"
                  label={t('host.shell.envRemove')}
                  small
                  onclick={() => removeEnvVar(index)}
                />
              </div>
            {/each}
          </div>
          <div class="switch-row">
            <span class="switch-label">{t('host.shell.envShellExport')}</span>
            <Switch bind:checked={shell.envShellExport} label={t('host.shell.envShellExport')} />
          </div>
          <p class="hint">{t('host.shell.envShellExportHint')}</p>
        {/if}
      </div>

      <label class="field-control">
        {t('host.shell.encoding')}
        <Select bind:value={shell.encoding} options={encodingOptions} />
      </label>

      <div class="field">
        <div class="switch-row">
          <span class="switch-label">{t('host.shell.tmux')}</span>
          <Switch bind:checked={shell.tmuxEnabled} label={t('host.shell.tmux')} />
        </div>
        {#if shell.tmuxEnabled}
          <div class="row tmux-row">
            <label>
              {t('host.shell.tmuxSession')}
              <input
                class="mono"
                bind:value={shell.tmuxSession}
                placeholder="main"
                autocomplete="off"
                spellcheck="false"
              />
            </label>
            <label>
              {t('host.shell.tmuxWindow')}
              <input
                class="mono"
                bind:value={shell.tmuxWindow}
                placeholder={t('host.shell.tmuxWindowPlaceholder')}
                autocomplete="off"
                spellcheck="false"
              />
            </label>
          </div>
          <p class="hint">{t('host.shell.tmuxHint')}</p>
        {/if}
      </div>
    </div>
  {/if}
</section>

{#if snippetPickerOpen}
  <div
    use:portal
    id={snippetMenuId}
    class="snippet-popover"
    class:above={snippetPos.above}
    role="listbox"
    style:left="{snippetPos.left}px"
    style:top="{snippetPos.top}px"
    style:width="{snippetPos.width}px"
  >
    {#each snippets as snippet (snippet.id)}
      <button
        type="button"
        class="snippet-option"
        role="option"
        aria-selected="false"
        onclick={() => applySnippet(snippet)}
      >
        <span class="snippet-name">{snippet.name}</span>
        <code class="snippet-cmd">{snippet.command}</code>
      </button>
    {:else}
      <p class="snippet-empty">{t('host.shell.noSnippets')}</p>
    {/each}
  </div>
{/if}

<style>
  .shell-card {
    display: flex;
    flex-direction: column;
    border-radius: var(--radius-md);
    background: var(--fill);
    box-shadow: 0 0 0 0.5px var(--separator);
    overflow: hidden;
  }
  .section-toggle {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    width: 100%;
    min-width: 0;
    height: auto;
    min-height: 36px;
    padding: var(--space-2) var(--space-3);
    border: none;
    border-radius: 0;
    background: transparent;
    color: var(--fg);
    font: inherit;
    text-align: left;
    cursor: pointer;
    transition: background-color var(--dur-fast) var(--ease-out);
  }
  .section-toggle:hover {
    background: var(--fill-hover);
  }
  .title {
    display: inline-flex;
    align-items: center;
    gap: var(--space-2);
    font-size: var(--text-body);
    font-weight: 500;
    white-space: nowrap;
  }
  .title :global(svg) {
    color: var(--accent);
  }
  .badges {
    display: flex;
    flex: 1;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 4px;
    min-width: 0;
  }
  .badge {
    max-width: 140px;
    padding: 1px 6px;
    border-radius: var(--radius-pill);
    background: var(--accent-soft);
    color: var(--accent);
    font-size: var(--text-caption);
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chevron {
    display: inline-flex;
    flex: none;
    margin-left: auto;
    color: var(--fg-muted);
  }
  .badges + .chevron {
    margin-left: 0;
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding: var(--space-3);
    border-top: 0.5px solid var(--separator);
    background: color-mix(in srgb, var(--surface) 65%, transparent);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .field-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }
  .field-head label,
  .field-label {
    display: inline;
    color: var(--fg-muted);
    font-size: var(--text-footnote);
    font-weight: 500;
  }
  .field-control {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .inline-action {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    height: auto;
    padding: 2px 6px;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--accent);
    font: inherit;
    font-size: var(--text-footnote);
    cursor: pointer;
  }
  .inline-action:hover:not(:disabled) {
    background: var(--accent-soft);
  }
  .inline-action:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--text-footnote);
  }
  textarea.mono {
    resize: vertical;
  }
  .env-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .env-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .env-name {
    flex: 0.9 1 110px;
    min-width: 0;
  }
  .env-value {
    flex: 1.4 1 140px;
    min-width: 0;
  }
  .eq {
    flex: none;
    color: var(--fg-subtle);
    font-family: var(--font-mono);
  }
  .switch-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
    min-height: 24px;
  }
  .switch-label {
    color: var(--fg);
    font-size: var(--text-body);
  }
  .tmux-row {
    display: flex;
    gap: var(--space-2);
  }
  .tmux-row > label {
    flex: 1;
    min-width: 0;
  }
  .hint {
    margin: 0;
    color: var(--fg-muted);
    font-size: var(--text-footnote);
    line-height: 1.4;
  }
  .snippet-popover {
    position: fixed;
    z-index: 1000;
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 240px;
    padding: 5px;
    overflow-y: auto;
    border-radius: var(--radius-md);
    background: var(--material-popover);
    box-shadow: var(--glass-edge), var(--shadow-lg);
  }
  .snippet-popover.above {
    transform: translateY(-100%);
  }
  .snippet-option {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    width: 100%;
    min-width: 0;
    height: auto;
    padding: 6px 8px;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--fg);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .snippet-option:hover {
    background: var(--accent);
    color: var(--accent-fg);
  }
  .snippet-name {
    font-size: var(--text-body);
    font-weight: 500;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .snippet-cmd {
    max-width: 100%;
    color: var(--fg-muted);
    font-family: var(--font-mono);
    font-size: var(--text-caption);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .snippet-option:hover .snippet-cmd {
    color: color-mix(in srgb, var(--accent-fg) 82%, transparent);
  }
  .snippet-empty {
    margin: 0;
    padding: var(--space-2) var(--space-3);
    color: var(--fg-muted);
    font-size: var(--text-footnote);
  }
  @media (max-width: 520px) {
    .env-row {
      flex-wrap: wrap;
    }
    .env-name {
      flex: 1 1 120px;
    }
    .env-value {
      flex: 1 1 150px;
    }
    .tmux-row {
      flex-wrap: wrap;
    }
    .tmux-row > label {
      flex: 1 1 100%;
    }
  }
</style>
