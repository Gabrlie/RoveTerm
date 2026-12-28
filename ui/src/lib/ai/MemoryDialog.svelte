<script lang="ts">
  // Inspect, edit, or clear persistent AI agent memory (host/local + global scopes).
  import Dialog from '../ui/Dialog.svelte';
  import { ask } from '../ui/confirm.svelte';
  import { notify } from '../ui/toast.svelte';
  import { errorText, t } from '../i18n';
  import { aiMemoryClear, aiMemoryGet, aiMemorySet } from '../ipc';

  const MAX_MEMORY_BYTES = 8 * 1024;

  interface Props {
    /** Scope key for the active host (`host:<id>` or `local`), or null for Fleet/Quick. */
    hostScope: string | null;
    hostLabel: string;
    onclose: () => void;
  }

  let { hostScope, hostLabel, onclose }: Props = $props();

  let chosenTab = $state<'host' | 'global' | null>(null);
  const tab = $derived<'host' | 'global'>(chosenTab ?? (hostScope ? 'host' : 'global'));
  let hostText = $state('');
  let globalText = $state('');
  let loading = $state(true);
  let saving = $state(false);
  let error = $state('');

  const activeScope = $derived(tab === 'host' && hostScope ? hostScope : 'global');
  const activeText = $derived(tab === 'host' && hostScope ? hostText : globalText);
  const bytes = $derived(new TextEncoder().encode(activeText.trim()).length);
  const overLimit = $derived(bytes > MAX_MEMORY_BYTES);

  async function load(): Promise<void> {
    loading = true;
    error = '';
    try {
      const [globalVal, hostVal] = await Promise.all([
        aiMemoryGet('global'),
        hostScope ? aiMemoryGet(hostScope) : Promise.resolve(''),
      ]);
      globalText = globalVal;
      hostText = hostVal;
    } catch (caught) {
      error = errorText(caught);
    } finally {
      loading = false;
    }
  }

  async function save(): Promise<void> {
    if (saving || overLimit) return;
    saving = true;
    error = '';
    try {
      await aiMemorySet(activeScope, activeText);
      notify(t('ai.memory.saved'), 'success');
      onclose();
    } catch (caught) {
      error = errorText(caught);
    } finally {
      saving = false;
    }
  }

  async function clear(): Promise<void> {
    if (saving) return;
    const confirmed = await ask({
      title: t('ai.memory.clearTitle'),
      message: t('ai.memory.clearConfirm'),
      confirmLabel: t('ai.memory.clear'),
      danger: true,
    });
    if (!confirmed) return;
    saving = true;
    error = '';
    try {
      await aiMemoryClear(activeScope);
      if (tab === 'host' && hostScope) hostText = '';
      else globalText = '';
      notify(t('ai.memory.cleared'), 'info');
    } catch (caught) {
      error = errorText(caught);
    } finally {
      saving = false;
    }
  }

  $effect(() => {
    void load();
  });
</script>

<Dialog presentation="page" title={t('ai.memory.title')} {onclose} width={560}>
  {#if hostScope}
    <div class="segmented" role="tablist" aria-label={t('ai.memory.title')}>
      <button type="button" role="tab" aria-selected={tab === 'host'} class:active={tab === 'host'} onclick={() => (chosenTab = 'host')}>
        {t('ai.memory.hostTab', { host: hostLabel })}
      </button>
      <button type="button" role="tab" aria-selected={tab === 'global'} class:active={tab === 'global'} onclick={() => (chosenTab = 'global')}>
        {t('ai.memory.globalTab')}
      </button>
    </div>
  {/if}

  <p class="hint">{tab === 'host' && hostScope ? t('ai.memory.hostHint') : t('ai.memory.globalHint')}</p>

  {#if loading}
    <div class="skeleton" style="height: 160px;"></div>
  {:else if tab === 'host' && hostScope}
    <textarea class="editor" rows="10" bind:value={hostText} placeholder={t('ai.memory.placeholder')} disabled={saving}></textarea>
  {:else}
    <textarea class="editor" rows="10" bind:value={globalText} placeholder={t('ai.memory.placeholder')} disabled={saving}></textarea>
  {/if}

  <div class="meta">
    <span class="bytes" class:over={overLimit}>{bytes} / {MAX_MEMORY_BYTES} B</span>
    <span>{t('ai.memory.securityNote')}</span>
  </div>

  {#if error}<p class="error">{error}</p>{/if}

  {#snippet actions()}
    <button type="button" class="secondary danger-text" disabled={saving || loading || !activeText.trim()} onclick={() => void clear()}>{t('ai.memory.clear')}</button>
    <span class="spacer"></span>
    <button type="button" class="secondary" disabled={saving} onclick={onclose}>{t('common.close')}</button>
    <button type="button" class="primary" disabled={saving || loading || overLimit} onclick={() => void save()}>{t('common.save')}</button>
  {/snippet}
</Dialog>

<style>
  .hint {
    margin: var(--space-2) 0;
    color: var(--fg-muted);
    font-size: var(--text-footnote);
    line-height: 1.45;
  }
  .editor {
    width: 100%;
    min-height: 180px;
    font-family: var(--font-mono);
    font-size: var(--text-footnote);
    line-height: 1.5;
    resize: vertical;
  }
  .meta {
    display: flex;
    justify-content: space-between;
    gap: var(--space-2);
    margin-top: var(--space-2);
    color: var(--fg-muted);
    font-size: var(--text-caption);
  }
  .bytes.over {
    color: var(--danger);
    font-weight: 600;
  }
  .error {
    margin-top: var(--space-2);
    color: var(--danger);
    font-size: var(--text-footnote);
  }
  .spacer {
    flex: 1;
  }
  .danger-text {
    color: var(--danger);
  }
</style>
