<script lang="ts" module>
  import type { Snippet } from "svelte";
  export type PhoneSearchType = { id: string; label: string; count?: number; disabled?: boolean; title?: string; describedby?: string };
  /** What App hands a discovery page on a phone: its Back button, the party button and the type choice. */
  /** The pages a destination is made of (Shows, Venues, Live songs): chosen in the type button, never as filters. */
  export type PhoneSearchPages = { title: string; items: readonly PhoneSearchType[]; value: string; onPage: (id: string) => void };
  export type PhoneSearchNav = { back?: Snippet; party?: Snippet; types: readonly PhoneSearchType[]; type: string; onType: (id: string) => void };
</script>

<script lang="ts">
  // The one top row of Search, Concerts, Works and By place on a phone: back, the page's field, the type button
  // (which also names the page) and one filter button.
  import { tick } from "svelte";
  import { sectionKind } from "./lib/print-theme";
  import PhoneSheet from "./PhoneSheet.svelte";
  import FilterWindow from "./FilterWindow.svelte";

  let { back, party, types, type, onType, field, typeButton = $bindable(), showType = true, pages, filters, onReset, onFilter, filterControl, filterPanel = false, filterExpanded = false, filterControls, filterButton = $bindable(), badge = 0, alert = false, filterLabel = "Filters", typeLabel, typeName, filtersOpen = $bindable(false) }: Partial<PhoneSearchNav> & {
    /** The field with its own controls (clear, submit, cancel). */
    field: Snippet;
    typeButton?: HTMLButtonElement;
    showType?: boolean;
    pages?: PhoneSearchPages;
    /** Filters for the window this row opens itself. */
    filters?: Snippet;
    /** Resets that window; given only while something is set. */
    onReset?: () => void;
    /** For a page that has its own filter window. */
    onFilter?: () => void;
    /** A page whose list bar already has the filter button and window puts it here. */
    filterControl?: Snippet;
    /** `filters` is the shared filter panel. */
    filterPanel?: boolean;
    filterExpanded?: boolean;
    filterControls?: string;
    filterButton?: HTMLButtonElement;
    badge?: number;
    /** Something in the filter window needs attention (a source failed). */
    alert?: boolean;
    filterLabel?: string;
    filtersOpen?: boolean;
    /** What the type button reads when the page says more than its type ("Chile · Albums"). */
    typeLabel?: string;
    /** Its accessible name, when the visible words alone do not say which page type this is. */
    typeName?: string;
  } = $props();

  let typesOpen = $state(false);
  const current = $derived(pages?.items.find(item => item.id === pages.value) ?? types?.find(item => item.id === type));
  // With pages of its own, the destination is the group above rather than one of the other types.
  const others = $derived(pages ? types?.filter(item => item.id !== type) : types);
  async function choosePage(id: string) {
    typesOpen = false;
    await tick();
    if (id !== pages?.value) pages?.onPage(id);
  }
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
  {#if showType && types && (types.length > 1 || pages)}
    <button type="button" class="phone-search-type" aria-haspopup="dialog" aria-expanded={typesOpen} aria-label={`Show: ${typeName ?? typeLabel ?? current?.label ?? "All"}`}
      bind:this={typeButton} onclick={() => typesOpen = true}><span>{typeLabel ?? current?.label ?? "All"}</span><span aria-hidden="true">▾</span></button>
  {/if}
  {#if filterControl}
    {@render filterControl()}
  {:else if filters || onFilter}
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
    {#if pages}
      <h3 class="type-group">{pages.title}</h3>
      <div class="type-sheet type-pages">
        {#each pages.items as item (item.id)}
          <button type="button" class="sheet-row" aria-pressed={item.id === pages.value} onclick={() => void choosePage(item.id)}><span>{item.label}</span></button>
        {/each}
      </div>
      <hr />
    {/if}
    <div class="type-sheet">
      {#each others ?? [] as item (item.id)}
        <button type="button" class="sheet-row" data-kind={sectionKind(item.id)} aria-pressed={item.id === type} disabled={item.disabled} title={item.title} aria-describedby={item.describedby} onclick={() => void choose(item.id)}>
          <span>{item.label}</span>{#if item.count !== undefined}<small>{item.count}</small>{/if}
        </button>
      {/each}
    </div>
  </PhoneSheet>
{/if}
{#if filtersOpen && filters}
  <FilterWindow {onReset} panel={filterPanel} onClose={() => filtersOpen = false}>{@render filters()}</FilterWindow>
{/if}

<style>
  .phone-search-row { display: flex; align-items: center; gap: 4px; min-width: 0; }
  .phone-search-field { flex: 1 1 0; min-width: 0; display: flex; align-items: center; gap: 4px; }
  .phone-search-row > button { flex: none; min-height: 44px; margin: 0; }
  /* Back and page actions come from the shell: centre their glyphs on the row like the buttons here. */
  .phone-search-row > :global(button) { display: inline-flex; align-items: center; justify-content: center; line-height: 1; }
  .phone-search-type { display: flex; align-items: center; gap: 4px; max-width: 8.5rem; padding: 0 8px; font-weight: 600; color: var(--accent); }
  .phone-search-type span:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .phone-filters-open { position: relative; width: 44px; display: inline-grid; place-items: center; padding: 0; background: transparent; border: 0; box-shadow: none; }
  .phone-filters-open.filters-active { color: var(--accent); }
  .phone-filters-badge { position: absolute; top: 2px; right: 0; display: grid; place-items: center; min-width: 18px; height: 18px; border-radius: 9px; background: var(--accent); color: var(--accent-ink); font-size: 11px; font-weight: 700; }
  .phone-filters-badge.alert { background: var(--danger, #e79a93); }
  .type-sheet { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 2px 12px; }
  .type-sheet button.sheet-row { justify-content: space-between; padding-inline: 10px; font-weight: 600; }
  .type-sheet button[aria-pressed="true"] { background: var(--raised); color: var(--accent); }
  /* Rave's accent is its ink, so the chosen type is drawn inverted, like a chosen tab there. */
  :global(.app-shell:is([data-theme="rave"], [data-theme="rave-dark"])) .type-sheet button[aria-pressed="true"] { background: var(--text); color: var(--base); }
  .type-sheet small { color: var(--muted); font-weight: 400; }
  .type-group { margin: 0; padding-inline: 10px; color: var(--muted); font-size: 12px; font-weight: 600; text-transform: uppercase; letter-spacing: .04em; }
  hr { width: 100%; margin: 4px 0; border: 0; border-top: 1px solid var(--line); }
</style>
