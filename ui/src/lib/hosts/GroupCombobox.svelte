<script lang="ts">
  // Editable host group field with a glass popover listing existing groups for 1-click selection,
  // while still letting the user type any new group name or clear the group.
  import Icon from '../ui/Icon.svelte';
  import { t } from '../i18n';
  import { filterHostGroups, type HostGroupOption } from './grouping';

  interface Props {
    value: string;
    options: HostGroupOption[];
    placeholder?: string;
  }

  let { value = $bindable(), options, placeholder }: Props = $props();

  const listId = `group-combo-${Math.random().toString(36).slice(2, 10)}`;
  let open = $state(false);
  let highlighted = $state(0);
  let container = $state<HTMLDivElement>();
  let inputEl = $state<HTMLInputElement>();
  let position = $state({ left: 0, top: 0, width: 0, above: false });

  const trimmed = $derived(value.trim());
  const filtered = $derived(filterHostGroups(options, value));
  const exactMatch = $derived(
    trimmed.length > 0 && options.some((option) => option.name.toLowerCase() === trimmed.toLowerCase()),
  );
  const showCreate = $derived(trimmed.length > 0 && !exactMatch);
  const itemCount = $derived(filtered.length + (showCreate ? 1 : 0));

  function place(): void {
    if (!container) return;
    const rect = container.getBoundingClientRect();
    const rowHeight = window.innerWidth < 768 ? 38 : 30;
    const listHeight = Math.min(Math.max(itemCount, 1) * rowHeight + 10, 240);
    const above = rect.bottom + listHeight > window.innerHeight && rect.top > listHeight;
    position = { left: rect.left, top: above ? rect.top - 4 : rect.bottom + 4, width: rect.width, above };
  }

  function show(): void {
    if (options.length === 0 && !showCreate) return;
    place();
    highlighted = 0;
    open = true;
  }

  function choose(name: string): void {
    value = name;
    open = false;
  }

  function clear(): void {
    value = '';
    inputEl?.focus();
    if (options.length > 0) show();
  }

  function onInput(): void {
    if (options.length > 0 || value.trim().length > 0) {
      place();
      highlighted = 0;
      open = itemCount > 0;
    } else {
      open = false;
    }
  }

  function onKeydown(event: KeyboardEvent): void {
    if (!open) {
      if (event.key === 'ArrowDown' && itemCount > 0) {
        event.preventDefault();
        show();
      }
      return;
    }
    switch (event.key) {
      case 'ArrowDown':
        if (itemCount > 0) highlighted = (highlighted + 1) % itemCount;
        event.preventDefault();
        break;
      case 'ArrowUp':
        if (itemCount > 0) highlighted = (highlighted - 1 + itemCount) % itemCount;
        event.preventDefault();
        break;
      case 'Enter': {
        const match = filtered[highlighted];
        if (match) {
          event.preventDefault();
          choose(match.name);
        } else if (showCreate && highlighted === filtered.length) {
          event.preventDefault();
          choose(trimmed);
        }
        break;
      }
      case 'Escape':
        event.stopPropagation();
        event.preventDefault();
        open = false;
        break;
      case 'Tab':
        open = false;
        break;
    }
  }

  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }

  function onWindowPointerDown(event: PointerEvent): void {
    if (!open) return;
    const target = event.target as Node;
    if (container?.contains(target) || document.getElementById(listId)?.contains(target)) return;
    open = false;
  }
</script>

<svelte:window onpointerdowncapture={onWindowPointerDown} onresize={() => (open = false)} />

<div class="combo" class:open bind:this={container}>
  <input
    bind:this={inputEl}
    class="bare"
    bind:value
    {placeholder}
    autocomplete="off"
    spellcheck="false"
    role="combobox"
    aria-autocomplete="list"
    aria-expanded={open}
    aria-controls={listId}
    onfocus={() => {
      if (options.length > 0) show();
    }}
    oninput={onInput}
    onkeydown={onKeydown}
  />
  {#if value}
    <button
      type="button"
      class="tool"
      aria-label={t('host.groupClear')}
      tabindex="-1"
      onpointerdown={(event) => event.preventDefault()}
      onclick={clear}
    >
      <Icon name="close" size={12} />
    </button>
  {/if}
  {#if options.length > 0}
    <button
      type="button"
      class="tool"
      aria-label={t('host.groupToggle')}
      tabindex="-1"
      onpointerdown={(event) => event.preventDefault()}
      onclick={() => {
        if (open) open = false;
        else {
          inputEl?.focus();
          show();
        }
      }}
    >
      <Icon name="chevronsUpDown" size={13} />
    </button>
  {/if}
</div>

{#if open && itemCount > 0}
  <ul
    use:portal
    id={listId}
    class="list"
    class:above={position.above}
    role="listbox"
    style:left="{position.left}px"
    style:top="{position.top}px"
    style:min-width="{position.width}px"
  >
    {#each filtered as option, index (option.name)}
      {@const selected = option.name.toLowerCase() === trimmed.toLowerCase()}
      <li
        role="option"
        aria-selected={selected}
        class:highlighted={index === highlighted}
        onpointerenter={() => (highlighted = index)}
        onpointerdown={(event) => event.preventDefault()}
        onclick={() => choose(option.name)}
        onkeydown={() => {}}
      >
        <span class="mark">{#if selected}<Icon name="check" size={14} />{/if}</span>
        <span class="name">{option.name}</span>
        <span class="count">{option.count}</span>
      </li>
    {/each}
    {#if showCreate}
      <li
        role="option"
        aria-selected="false"
        class="create"
        class:highlighted={highlighted === filtered.length}
        onpointerenter={() => (highlighted = filtered.length)}
        onpointerdown={(event) => event.preventDefault()}
        onclick={() => choose(trimmed)}
        onkeydown={() => {}}
      >
        <span class="mark"><Icon name="add" size={13} /></span>
        <span class="name">{t('host.groupCreate', { name: trimmed })}</span>
      </li>
    {/if}
  </ul>
{/if}

<style>
  .combo {
    display: flex;
    align-items: center;
    gap: 2px;
    width: 100%;
    height: var(--control-height);
    padding: 0 4px 0 var(--space-2);
    border-radius: var(--radius-sm);
    background: var(--surface-raised);
    box-shadow:
      0 0 0 0.5px var(--border),
      0 0.5px 1.5px rgb(0 0 0 / 0.08);
    transition: box-shadow var(--dur-fast) var(--ease-out);
  }
  .combo:focus-within,
  .combo.open {
    box-shadow:
      0 0 0 1px color-mix(in srgb, var(--accent) 70%, transparent),
      var(--focus-ring);
  }
  .combo input {
    flex: 1;
    min-width: 0;
    height: 100%;
    color: var(--fg);
    font-size: var(--text-body);
    outline: none;
  }
  .tool {
    display: inline-flex;
    flex: none;
    align-items: center;
    justify-content: center;
    width: 22px;
    height: 22px;
    min-width: 0;
    padding: 0;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--fg-muted);
    cursor: pointer;
  }
  .tool:hover {
    background: var(--fill-hover);
    color: var(--fg);
  }
  .list {
    position: fixed;
    z-index: 1000;
    max-height: 240px;
    margin: 0;
    padding: 5px;
    overflow-y: auto;
    list-style: none;
    border-radius: var(--radius-md);
    background: var(--material-popover);
    box-shadow: var(--glass-edge), var(--shadow-lg);
    animation: pop var(--dur-fast) var(--ease-out);
  }
  .list.above {
    transform: translateY(-100%);
    animation: none;
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(-4px);
    }
  }
  li {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    height: 26px;
    padding: 0 var(--space-2) 0 var(--space-1);
    border-radius: var(--radius-xs);
    color: var(--fg);
    font-size: var(--text-body);
    white-space: nowrap;
    cursor: default;
  }
  li.highlighted {
    background: var(--accent);
    color: var(--accent-fg);
  }
  li.create {
    color: var(--accent);
  }
  li.create.highlighted {
    color: var(--accent-fg);
  }
  .mark {
    display: inline-flex;
    flex: none;
    width: 16px;
    color: inherit;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .count {
    flex: none;
    color: var(--fg-subtle);
    font-size: var(--text-caption);
    font-variant-numeric: tabular-nums;
  }
  li.highlighted .count {
    color: color-mix(in srgb, var(--accent-fg) 80%, transparent);
  }
  @media (max-width: 767px) {
    .combo {
      border-radius: 9px;
      padding: 0 6px 0 12px;
    }
    .tool {
      width: 28px;
      height: 28px;
    }
    li {
      height: 38px;
      padding: 0 12px 0 8px;
      border-radius: 6px;
    }
  }
</style>
