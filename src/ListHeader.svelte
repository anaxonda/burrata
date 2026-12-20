<script lang="ts">
  // The one top bar for every track list: a full-width "Search in <list>" field (filters as you type) and one icon
  // button that opens sort & filter options: a bottom sheet at phone width, a popover on wide screens. The sheet never
  // holds the text query. Layout follows width only.
  import { tick, type Snippet } from "svelte";
  import { isPhone } from "./lib/phone.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { claimHeaderDock, headerDock } from "./lib/header-dock.svelte";
  import FilterPanel from "./FilterPanel.svelte";
  import { activeCount as specActiveCount, saveState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  let { spec, filter = $bindable(), resultCount, noun = "track", onFilterChange, value = $bindable(""), listName, options, sourceControls, trailing, activeCount = 0, ariaLabel, oninput, onOptionsOpen, onClear, dock = false, totalCount }: {
    /** Rows before filtering; with `resultCount` it reads "12 of 312" while a filter is active. */
    totalCount?: number;
    /** Wide layouts: show this bar in the app header's search slot (one top row) instead of in the page. */
    dock?: boolean;
    /** The unified Sort & filter schema for this list. When set, the shared FilterPanel is drawn (and `options` is ignored). */
    spec?: ListFilterSpec;
    /** Current filter state for `spec` (bind it; the page applies it). Saved per list id as it changes. */
    filter?: ListFilterState;
    /** Live count shown at the bottom of the panel. */
    resultCount?: number;
    noun?: string;
    onFilterChange?: (state: ListFilterState) => void;
    value?: string;
    /** Name of the list, used in "Search in <name>". */
    listName: string;
    /** Sort and filter controls (no text query). Omit when the list has none. */
    options?: Snippet;
    /** With `spec`: page-specific controls shown inside the panel's Source section. */
    sourceControls?: Snippet;
    trailing?: Snippet;
    /** Non-default sort/filter settings, shown as a badge on the icon button. */
    activeCount?: number;
    /** Accessible name when it should differ from the placeholder. */
    ariaLabel?: string;
    oninput?: () => void;
    onOptionsOpen?: () => void;
    onClear?: () => void;
  } = $props();
  const phone = $derived(isPhone());
  const hasOptions = $derived(Boolean(options || (spec && filter)));
  const badge = $derived(activeCount + (spec && filter ? specActiveCount(spec, filter) : 0));
  function filterChanged(next: ListFilterState) { if (spec) saveState(spec, next); onFilterChange?.(next); }
  let open = $state(false);
  let trigger = $state<HTMLButtonElement>();
  let popover = $state<HTMLDivElement>();
  let floating = $state(false);
  let panelTop = $state(0), panelLeft = $state(0);
  function positionPopover() {
    if (!floating || !trigger || !popover || !open) return;
    const anchor = trigger.getBoundingClientRect();
    const panel = popover.getBoundingClientRect();
    const gap = 8;
    panelLeft = Math.max(gap, Math.min(anchor.right - panel.width, window.innerWidth - gap - panel.width));
    panelTop = Math.max(gap, Math.min(anchor.bottom + gap, window.innerHeight - gap - panel.height));
  }
  function close() { open = false; trigger?.focus(); }
  $effect(() => {
    if (phone || !popover || typeof popover.showPopover !== "function") return;
    floating = true;
    if (!open) {
      popover.hidePopover();
      return;
    }
    popover.showPopover();
    positionPopover();
    const observer = new ResizeObserver(positionPopover);
    observer.observe(popover);
    return () => observer.disconnect();
  });
  // The docked bar renders in the app header, which can update before this page's own block is torn down: it reads
  // snapshots, refreshed only while this component is alive, never the page's props directly.
  let shownCount = $state<number | undefined>(undefined);
  let shownName = $state(""), shownAria = $state<string | undefined>(undefined), shownActive = $state(0);
  $effect.pre(() => { try { shownCount = resultCount; } catch { /* The page is being torn down: keep the last count. */ } shownName = listName; shownAria = ariaLabel; shownActive = badge; });
  const label = $derived(`Filter ${shownName}`);
  // The placeholder names the list and its size ("Filter 312 tracks…") so it never reads as the main search.
  const placeholder = $derived(typeof shownCount === "number" && shownCount > 0 ? `Filter ${shownCount} ${shownCount === 1 ? noun : noun + "s"}…` : `Filter ${shownName}…`);
  let focused = $state(false);
  let reveal = $state(false);
  let inputEl = $state<HTMLInputElement>();
  // On a phone the field is only a funnel until tapped; it folds back when empty and blurred.
  const collapsed = $derived(phone && !value && !focused && !reveal);
  const active = $derived(Boolean(value));
  const countLabel = $derived(typeof shownCount === "number" ? (typeof totalCount === "number" ? `${shownCount} of ${totalCount}` : `${shownCount} found`) : "");
  const dockId = Symbol("list-header");
  // The bar lives in the page, directly below the banner/heading. It is sticky there, and only once it is pinned at the
  // top of its scroller (its natural position has scrolled out of view) does it move into the app header row (wide
  // layouts); scrolling back returns it. A pinned element is detected with one IntersectionObserver rooted at the
  // scroller (no scroll handlers); a spacer keeps the page height unchanged while docked.
  let barEl = $state<HTMLElement>();
  let spacerEl = $state<HTMLElement>();
  let scrolledAway = $state(false);
  let barHeight = $state(0);
  function scrollParent(node: HTMLElement): HTMLElement | null {
    for (let parent = node.parentElement; parent; parent = parent.parentElement) {
      if (/(auto|scroll|overlay)/.test(getComputedStyle(parent).overflowY)) return parent;
    }
    return null;
  }
  $effect(() => {
    const target = scrolledAway ? spacerEl : barEl;
    if (!target) return;
    if (!dock || phone || typeof IntersectionObserver === "undefined") { scrolledAway = false; return; }
    const root = scrollParent(target);
    const observer = new IntersectionObserver(entries => {
      const entry = entries[entries.length - 1];
      if (!entry) return;
      // Pinned: clipped by the scroller's top edge while the scroller has been scrolled.
      const clippedTop = (entry.boundingClientRect?.top ?? 0) < (entry.rootBounds?.top ?? 0);
      const pinned = (!entry.isIntersecting || (entry.intersectionRatio ?? 0) < 1) && clippedTop && (root ? root.scrollTop > 0 : window.scrollY > 0);
      if (pinned && !scrolledAway) { barHeight = barEl?.offsetHeight ?? barHeight; scrolledAway = true; }
      else if (!pinned && scrolledAway) scrolledAway = false;
    }, { root, rootMargin: "-1px 0px 0px 0px", threshold: [0, 0.99, 1] });
    observer.observe(target);
    return () => observer.disconnect();
  });
  $effect(() => {
    if (!dock || phone || !scrolledAway) return;
    return claimHeaderDock(dockId, bar) ?? undefined;
  });
  const docked = $derived(dock && !phone && scrolledAway && headerDock.owner === dockId);
  const countDescriptionId = $props.id();
</script>

<svelte:window onresize={positionPopover} onscroll={positionPopover}
  onkeydown={event => { if (!phone && open && event.key === "Escape" && !event.defaultPrevented) { event.preventDefault(); close(); } }}
  onpointerdown={event => { if (!phone && open && event.target instanceof Node && !popover?.contains(event.target) && !trigger?.contains(event.target)) open = false; }} />

{#snippet filterControls()}
  {#if spec && filter}
    <div class="list-option-controls"><FilterPanel {spec} {sourceControls} bind:filter={filter} count={shownCount} {noun} onchange={filterChanged} externalActive={activeCount > 0} onExternalReset={onClear} /></div>
  {:else}
    <div class="list-option-controls">{@render options?.()}</div>
  {/if}
{/snippet}

{#snippet bar()}
<div class="list-header" class:docked role="search" data-testid="list-header" bind:this={barEl}>
<div class="list-header-filter" class:active class:collapsed class:focused data-testid="list-filter">
    <button type="button" class="filter-funnel" tabindex={collapsed ? 0 : -1} aria-label={collapsed ? `Show ${label.toLowerCase()} field` : undefined} aria-hidden={collapsed ? undefined : "true"}
      onclick={() => { reveal = true; void tick().then(() => inputEl?.focus()); }}>
      <svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round"><path d="M3 5h18l-7 8v6l-4-2v-4z" /></svg>
    </button>
    <input class="list-header-search" type="search" bind:this={inputEl} bind:value placeholder={placeholder} aria-label={shownAria ?? label} autocomplete="off" oninput={() => oninput?.()}
      onfocus={() => { focused = true; }} onblur={() => { focused = false; reveal = false; }}
      onkeydown={event => { if (event.key === "Escape" && value) { value = ""; event.stopPropagation(); oninput?.(); } }} />
    {#if active}<span class="filter-count" aria-live="polite">{countLabel}{#if countLabel} · {/if}<button type="button" class="filter-clear" aria-label="Clear filter" onmousedown={event => event.preventDefault()} onclick={() => { value = ""; oninput?.(); inputEl?.focus(); }}>✕</button></span>{/if}
  </div>
  {#if hasOptions}
    <span class="list-header-tools">
      <button type="button" class="icon-button list-header-options" class:active={shownActive > 0} aria-label="Sort and filter" aria-describedby={shownActive > 0 ? countDescriptionId : undefined} aria-haspopup="dialog" aria-expanded={open} bind:this={trigger} onclick={() => { open = !open; if (open) onOptionsOpen?.(); }}>
        <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M4 7h16M7 12h10M10 17h4" /></svg>
      </button>
      {#if shownActive > 0}<span class="sr-only" id={countDescriptionId}>{shownActive} active {shownActive === 1 ? "filter" : "filters"}</span>{/if}
      {#if !phone}
        <div class="list-header-popover" class:floating bind:this={popover} popover="manual" role="dialog" aria-label="Sort and filter" hidden={!open}
          style:top={floating ? `${panelTop}px` : undefined} style:left={floating ? `${panelLeft}px` : undefined}>
          {@render filterControls()}
          {#if !spec}<div class="list-option-footer">
            {#if onClear}<button type="button" onclick={onClear}>Clear filters</button>{/if}
            <button type="button" onclick={close}>Done</button>
          </div>{/if}
        </div>
      {/if}
    </span>
  {/if}
  {@render trailing?.()}
</div>
{/snippet}
{#if !docked}{@render bar()}{:else}<div class="list-header-spacer" bind:this={spacerEl} style:height="{barHeight}px" aria-hidden="true"></div>{/if}
{#if open && phone && hasOptions}<PhoneSheet label="Sort and filter" title="Sort & filter" onClose={close} closeLabel="Done" closeX footer={!spec} expandable={Boolean(spec)} onClear={spec ? undefined : onClear}>{@render filterControls()}</PhoneSheet>{/if}

<style>
  .list-header { position: sticky; top: 0; z-index: 4; background: var(--panel, var(--surface)); display: flex; align-items: center; gap: 6px; width: 100%; min-width: 0; box-sizing: border-box; }
  .list-header-spacer { position: sticky; top: 0; }
  .list-header.docked { position: static; z-index: auto; flex: 1 1 auto; background: none; }
  /* The Back button comes first on every list page, wherever the page's trailing actions put it. */
  .list-header > :global(.mobile-list-back) { order: -1; }
  /* The in-list filter is a quiet single line (funnel, no box, underline on focus), unlike the main search field. */
  .list-header-filter { flex: 1 1 auto; min-width: 0; display: flex; align-items: center; gap: 6px; min-height: 40px; box-sizing: border-box; padding-inline: 4px; border-bottom: 1px solid color-mix(in srgb, var(--muted) 35%, transparent); color: var(--muted); }
  .list-header-filter.focused { border-bottom-color: var(--accent); }
  .list-header-filter.active { border-bottom-color: var(--accent); background: color-mix(in srgb, var(--accent) 9%, transparent); color: var(--text); }
  .filter-funnel { flex: none; display: grid; place-items: center; width: 24px; height: 24px; min-height: 0; padding: 0; border: 0; background: transparent; color: inherit; pointer-events: none; }
  .list-header-filter.collapsed .filter-funnel { pointer-events: auto; width: 44px; height: 40px; }
  .list-header-search { flex: 1 1 auto; min-width: 0; min-height: 36px; box-sizing: border-box; border: 0; border-radius: 0; background: transparent; box-shadow: none; outline: none; padding: 0; font-size: .85rem; color: var(--text); -webkit-appearance: none; appearance: none; }
  .list-header-search::placeholder { color: var(--muted); opacity: .85; }
  .list-header-search::-webkit-search-cancel-button { display: none; }
  .list-header:has(.list-header-filter.collapsed) { background: transparent; width: auto; flex: none; }
  .list-header-filter.collapsed { flex: 0 0 auto; border-bottom-color: transparent; padding-inline: 0; }
  .list-header-filter.collapsed .list-header-search, .list-header-filter.collapsed .filter-count { display: none; }
  .filter-count { flex: none; display: inline-flex; align-items: center; gap: 4px; font-size: .75rem; color: var(--accent); white-space: nowrap; }
  .filter-clear { min-width: 24px; min-height: 24px; padding: 0; border: 0; background: transparent; color: inherit; cursor: pointer; }
  .list-header-tools { position: relative; flex: none; }
  .list-header-options { --btn-height: 44px; position: relative; height: 44px; }
  .list-header-options[aria-expanded="true"] { background: var(--button-down); }
  .list-header-options.active { color: var(--accent); border-color: var(--accent); }
  .list-header-popover[hidden] { display: none; }
  .list-header-popover { position: absolute; z-index: 30; top: 100%; right: 0; display: flex; flex-direction: column; gap: 8px; width: min(22rem, calc(100vw - 16px)); max-height: min(32rem, calc(100dvh - 16px)); padding: 10px; box-sizing: border-box; background: var(--panel, #1b1d20); color: var(--text); border: 1px solid var(--border, #383d43); border-radius: 8px; }
  .list-header-popover.floating { position: fixed; inset: auto; margin: 0; overflow: hidden; }
  .list-option-controls { display: grid; gap: 8px; min-width: 0; padding: 2px; }
  .list-header-popover .list-option-controls { min-height: 0; overflow: auto; }
  .list-option-controls :global(label:not(:has(input[type="checkbox"]))) { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px; min-width: 0; margin: 0; white-space: normal; }
  .list-option-controls :global(label:has(input[type="checkbox"])) { display: flex; align-items: center; gap: 8px; min-height: 36px; margin: 0; }
  .list-option-controls :global(input:not([type="checkbox"])), .list-option-controls :global(select) { min-width: 0; max-width: 100%; }
  .list-option-controls :global(.duration-inputs > label) { justify-content: flex-start; }
  .list-option-footer { display: flex; gap: 8px; justify-content: flex-end; border-top: 1px solid var(--line); padding-top: 8px; }
  @media (max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .list-option-controls :global(select), .list-option-controls :global(input:not([type="checkbox"])), .list-option-controls :global(button) { min-height: 44px; font-size: 1rem; }
    .list-option-controls :global(label:has(input[type="checkbox"])) { min-height: 44px; }
  }
</style>
