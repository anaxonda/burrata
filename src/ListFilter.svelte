<script lang="ts">
  // The one filter field for list screens: a compact search input; on phones a
  // search icon that expands the field so it does not take a row of its own.
  let { value = $bindable(""), label = "Filter this view", placeholder = "Filter this view…", compact = false }: {
    value?: string; label?: string; placeholder?: string; compact?: boolean;
  } = $props();
  let open = $state(false);
  const expanded = $derived(!compact || open || value.trim() !== "");
  let input = $state<HTMLInputElement | null>(null);
  function show() { open = true; queueMicrotask(() => input?.focus()); }
  function clear() { value = ""; open = false; }
</script>

{#if expanded}
  <span class="list-filter">
    <input bind:this={input} type="search" bind:value {placeholder} aria-label={label} onkeydown={event => { if (event.key === "Escape") clear(); }} />
    {#if compact}<button type="button" class="list-filter-close" aria-label={`Clear ${label.toLowerCase()}`} onclick={clear}>×</button>{/if}
  </span>
{:else}
  <button type="button" class="list-filter-toggle" aria-label={label} aria-expanded="false" title={label} onclick={show}>⌕</button>
{/if}

<style>
  .list-filter{display:inline-flex;align-items:center;gap:4px;min-width:0;max-width:100%}
  .list-filter input{min-width:0;flex:1 1 12rem;box-sizing:border-box}
  .list-filter-toggle,.list-filter-close{min-width:44px;min-height:44px;border:0;background:transparent;font-size:18px;color:var(--accent)}
</style>
