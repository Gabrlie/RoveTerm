<script lang="ts">
  // The transfer's direction, destination, progress, and available actions.
  import Icon from '../ui/Icon.svelte';
  import IconButton from '../ui/IconButton.svelte';
  import { errorText, t } from '../i18n';
  import type { TransferUpdate } from '../ipc';
  import { isMobile } from '../platform';
  import { notify } from '../ui/toast.svelte';
  import { formatSize } from './format';
  import { isFinal, progress } from './transferview';
  import { transfers } from './transfers.svelte';

  let { row }: { row: TransferUpdate } = $props();
  let exporting = $state(false);

  const failure = $derived(row.error ? errorText({ code: `fs.${row.error.kind}`, message: row.error.detail ?? '' }) : '');
  const indeterminate = $derived(
    row.state === 'running' &&
      (row.phase === 'scanning' ||
        row.phase === 'verifying' ||
        row.phase === 'extracting' ||
        (row.bytes_total === 0 && row.bytes_done > 0)),
  );
  const status = $derived.by(() => {
    if (row.state === 'running') {
      if (row.phase === 'scanning') {
        return row.files_total > 0
          ? t('transfer.scanningCount', { files: row.files_total, size: formatSize(row.bytes_total) })
          : t('transfer.scanning');
      }
      if (row.phase === 'verifying') return t('transfer.verifying');
      if (row.phase === 'extracting') return t('transfer.extracting');
      if (row.bytes_total === 0 && row.bytes_done > 0) return formatSize(row.bytes_done);
      const sizeText = `${formatSize(row.bytes_done)} / ${formatSize(row.bytes_total)}`;
      return row.files_total > 1 ? `${row.files_done}/${row.files_total} · ${sizeText}` : sizeText;
    }
    if (row.state === 'done' && row.skipped) return t('transfer.skipped');
    if (row.state === 'done') return row.bytes_total > 0 ? formatSize(row.bytes_total) : t('transfer.done');
    return t(`transfer.${row.state}`);
  });
  const where = $derived(row.tag === 'download' ? row.src_label : row.dst_label);

  function reveal(): void {
    transfers.reveal(row.id).catch((error: unknown) => notify(errorText(error), 'error'));
  }

  async function exportFile(): Promise<void> {
    if (exporting) return;
    exporting = true;
    try {
      const saved = await transfers.exportFile(row.id);
      if (saved) notify(t('transfer.exported'), 'info');
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      exporting = false;
    }
  }
</script>

<div class="row" class:failed={row.state === 'failed'} title={failure || row.dst_path}>
  <span class="icon" class:upload={row.tag === 'upload'}><Icon name={row.tag === 'upload' ? 'upload' : 'download'} size={14} /></span>
  <div class="main">
    <div class="line">
      <span class="name">{row.name}</span>
      <span class="status">{failure || status}</span>
    </div>
    {#if !isFinal(row)}
      <span class="bar" class:indeterminate><span style:width={indeterminate ? undefined : `${progress(row)}%`}></span></span>
    {:else}
      <span class="where">{where}</span>
    {/if}
  </div>
  {#if !isFinal(row)}
    <IconButton icon="close" small label={t('files.cancelTransfer')} onclick={() => void transfers.cancel(row.id)} />
  {:else if row.tag === 'download' && row.state === 'done' && !row.skipped}
    {#if isMobile}
      <div class="actions">
        <IconButton icon="share" small label={t('transfer.share')} onclick={reveal} />
        <IconButton icon="folderDownload" small label={t('transfer.export')} disabled={exporting} onclick={() => void exportFile()} />
      </div>
    {:else}
      <IconButton icon="folder" small label={t('transfer.reveal')} onclick={reveal} />
    {/if}
  {/if}
</div>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-width: 0;
    padding: 6px var(--space-2);
    border-radius: var(--radius-sm);
  }
  .row:hover {
    background: var(--fill-hover);
  }
  .actions {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    flex: none;
  }
  .icon {
    display: grid;
    place-items: center;
    flex: none;
    width: 26px;
    height: 26px;
    border-radius: var(--radius-sm);
    background: var(--accent-soft);
    color: var(--accent);
  }
  .icon.upload {
    background: var(--fill);
    color: var(--fg-muted);
  }
  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .line {
    display: flex;
    align-items: baseline;
    gap: var(--space-2);
    min-width: 0;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--text-footnote);
  }
  .status,
  .where {
    flex: none;
    color: var(--fg-muted);
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .where {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .failed .status {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--danger);
  }
  .bar {
    display: block;
    height: 4px;
    border-radius: 2px;
    background: var(--fill-hover);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width var(--dur-fast) linear;
  }
  .bar.indeterminate span {
    width: 35%;
    animation: transfer-indeterminate 1.2s ease-in-out infinite;
  }
  @keyframes transfer-indeterminate {
    0% {
      transform: translateX(-100%);
    }
    100% {
      transform: translateX(300%);
    }
  }
</style>
