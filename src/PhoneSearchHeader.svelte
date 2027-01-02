<script lang="ts" module>
  import type { Snippet } from "svelte";
  export type PhoneSearchType = { id: string; label: string; count?: number; disabled?: boolean; title?: string; describedby?: string };
  /** What App hands a discovery page on a phone: its Back button, the party button and the type choice. */
  export type PhoneSearchNav = { back?: Snippet; party?: Snippet; types: readonly PhoneSearchType[]; type: string; onType: (id: string) => void };
</script>

<script lang="ts">
  // The one top row of Search, Concerts, Works and By place on a phone: back, the page's field, the type button
  // (which also names the page) and one filter button.
  import { tick } from "svelte";
  import PhoneSheet from "./PhoneSheet.svelte";

  let { back, party, types, type, onType, field, typeButton = $bindable(), showType = true, filters, onFilter, filterExpanded = false, filterControls, filterButton = $bindable(), badge = 0, alert = false, filterLabel = "Filters", filtersOpen = $bindable(false) }: Partial<PhoneSearchNav> & {
    /** The field with its own controls (clear, submit, cancel). */
    field: Snippet;
    typeButton?: HTMLButtonElement;
    showType?: boolean;
    /** Page choices for the filter window this row opens itself. */
    filters?: Snippet;
    /** For a page that has its own filter window. */
    onFilter?: () => void;
    filterExpanded?: boolean;
    filterControls?: string;
    filterButton?: HTMLButtonElement;
    badge?: number;
    /** Something in the filter window needs attention (a source failed). */
    alert?: boolean;
    filterLabel?: string;
    filtersOpen?: boolean;
  } = $props();

  let typesOpen = $state(false);
  const current = $derived(types?.find(item => item.id === type));
  const label = $derived(`${filterLabel}${badge ? `, ${badge} active filter${badge === 1 ? "" : "s"}` : ""}${alert ? ", a source is unavailable" : ""}`);

  async function choose(id: string) {
    typesOpen = false;
    await tick();
    if (id !== type) onType?.(id);
  }
</script>

<div class="phone-search-row">
  {@render back?.()}
  <div class="phone-search-field">{@render field()}</div>
  {#if showType && types && types.length > 1}
    <button type="button" class="phone-search-type" aria-haspopup="dialog" aria-expanded={typesOpen} aria-label={`Show: ${current?.label ?? "All"}`}
      bind:this={typeButton} onclick={() => typesOpen = true}><span>{current?.label ?? "All"}</span><span aria-hidden="true">▾</span></button>
  {/if}
  {#if filters || onFilter}
    <button type="button" class="phone-filters-open" class:filters-active={badge > 0 || alert} aria-haspopup="dialog" aria-expanded={onFilter ? filterExpanded : filtersOpen} aria-controls={filterControls} aria-label={label}
      bind:this={filterButton} onclick={() => { if (onFilter) onFilter(); else filtersOpen = true; }}>
      <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M4 7h16M7 12h10M10 17h4" /></svg>
      {#if alert}<span class="phone-filters-badge alert" aria-hidden="true">!</span>{:else if badge}<span class="phone-filters-badge" aria-hidden="true">{badge}</span>{/if}
    </button>
  {/if}
  {@render party?.()}
</div>

{#if typesOpen && types}
  <PhoneSheet label="Show" title="Show" closeX onClose={() => typesOpen = false}>
    <div class="type-sheet">
      {#each types as item (item.id)}
        <button type="button" class="sheet-row" aria-pressed={item.id === type} disabled={item.disabled} title={item.title} aria-describedby={item.describedby} onclick={() => void choose(item.id)}>
          <span>{item.label}</span>{#if item.count !== undefined}<small>{item.count}</small>{/if}
        </button>
      {/each}
    </div>
  </PhoneSheet>
{/if}
{#if filtersOpen && filters}
  <PhoneSheet label="Filters" title="Filters" closeX closeLabel="Done" onClose={() => filtersOpen = false}>
    <div class="phone-search-filters">{@render filters()}</div>
  </PhoneSheet>
{/if}

<style>
  .phone-search-row { display: flex; align-items: center; gap: 4px; min-width: 0; }
  .phone-search-field { flex: 1 1 0; min-width: 0; display: flex; align-items: center; gap: 4px; }
  .phone-search-row > button { flex: none; min-height: 44px; margin: 0; }
  .phone-search-type { display: flex; align-items: center; gap: 4px; max-width: 8.5rem; padding: 0 8px; font-weight: 600; color: var(--accent); }
  .phone-search-type span:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .phone-filters-open { position: relative; width: 44px; display: inline-grid; place-items: center; padding: 0; background: transparent; border: 0; box-shadow: none; }
  .phone-filters-open.filters-active { color: var(--accent); }
  .phone-filters-badge { position: absolute; top: 2px; right: 0; display: grid; place-items: center; min-width: 18px; height: 18px; border-radius: 9px; background: var(--accent); color: var(--accent-ink); font-size: 11px; font-weight: 700; }
  .phone-filters-badge.alert { background: var(--danger, #e79a93); }
  .type-sheet { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 2px 12px; }
  .type-sheet button.sheet-row { justify-content: space-between; padding-inline: 10px; font-weight: 600; }
  .type-sheet button[aria-pressed="true"] { background: var(--raised); color: var(--accent); }
  .type-sheet small { color: var(--muted); font-weight: 400; }
  .phone-search-filters { display: grid; gap: 10px; min-width: 0; padding-block-start: 4px; }
  .phone-search-filters :global(.section-switcher button) { width: auto; flex: 1 0 auto; }
</style>
