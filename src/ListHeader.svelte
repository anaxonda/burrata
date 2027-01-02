<script lang="ts">
  // The one top bar for every track list: a full-width "Search in <list>" field (filters as you type) and one icon
  // button that opens sort & filter options: a bottom sheet at phone width, a popover on wide screens. The sheet never
  // holds the text query. Layout follows width only.
  import { flushSync, type Snippet } from "svelte";
  import { isPhone } from "./lib/phone.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { claimHeaderDock, headerDock } from "./lib/header-dock.svelte";
  import FilterPanel from "./FilterPanel.svelte";
  import SortMenu from "./SortMenu.svelte";
  import { placePopover, popoverBottom } from "./lib/popover-place";
  import { dismissable } from "./lib/dismiss";
  import { sortLabel } from "./lib/list-filters";
  import { activeCount as specActiveCount, countLabel as formatCount, saveState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  let { spec, filter = $bindable(), resultCount, noun = "track", onFilterChange, value = $bindable(""), listName, options, sourceControls, trailing, activeCount = 0, ariaLabel, oninput, onOptionsOpen, onClear, dock = false, totalCount, compact = false, sortName, actions, lead, sortText = false, fieldInPanel = false, panelExtra, badgeCount }: {
    /** For a page that counts its own filters: the badge, instead of counting the spec again. */
    badgeCount?: number;
    /** With `spec`: what the page adds at the end of the panel, above Reset. */
    panelExtra?: Snippet;
    /** Phone: this takes the place of the text field, which then opens with the filter options. */
    lead?: Snippet;
    /** Write the current order beside the sort icon. */
    sortText?: boolean;
    /** Dialogs and small sections: only the sort and filter buttons, no text field. `ariaLabel` then names the filter button. */
    compact?: boolean;
    /** With `compact`: the text field is the first thing in the filter panel. */
    fieldInPanel?: boolean;
    /** Accessible name of the sort button's menu when "Sort" alone is ambiguous. */
    sortName?: string;
    /** Page actions that stay visible between the field and the sort button. */
    actions?: Snippet;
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
  const hasSort = $derived(Boolean(spec?.sorts?.length && filter));
  // With sort in its own toolbar control, the options button only stays when the panel has something else to show.
  const panelHasMore = $derived(Boolean(spec && (spec.show?.length || spec.sources?.length || spec.types?.length || spec.length || spec.views?.length || spec.groups?.length || spec.extras?.length || sourceControls || spec.gridCards)));
  const leading = $derived(Boolean(phone && lead && !compact));
  const panelField = $derived(leading || compact && fieldInPanel);
  const hasOptions = $derived(Boolean(panelField || options || (spec && filter && (!hasSort || panelHasMore))));
  // With sort in its own control the panel only filters; page-supplied `options` may still hold both.
  const panelName = $derived(spec && filter ? "Filter" : "Sort and filter");
  const badge = $derived(badgeCount ?? (panelField && value.trim() ? 1 : 0) + activeCount + (spec && filter ? specActiveCount(spec, filter) : 0));
  function filterChanged(next: ListFilterState) { if (spec) saveState(spec, next); onFilterChange?.(next); }
  let open = $state(false);
  // With an apply step the panel edits this copy, taken each time it opens.
  let draft: ListFilterState | undefined = $state.raw();
  function openPanel() {
    open = !open;
    if (!open) return;
    draft = undefined;
    onOptionsOpen?.();
  }
  function applyDraft() {
    if (draft) { filter = draft; filterChanged(draft); }
    close();
  }
  let trigger = $state<HTMLButtonElement>();
  let popover = $state<HTMLDivElement>();
  let floating = $state(false);
  let panelTop = $state(0), panelLeft = $state(0), panelMax = $state(0);
  function positionPopover() {
    if (!floating || !trigger || !popover || !open) return;
    const panel = popover.getBoundingClientRect();
    // The height the panel would take with room to spare: its frame plus everything the scrolling part holds.
    const body = popover.querySelector(".list-option-controls");
    const height = panel.height + (body ? body.scrollHeight - body.clientHeight : 0);
    const at = placePopover(trigger.getBoundingClientRect(), { width: panel.width, height }, { width: window.innerWidth, bottom: popoverBottom(trigger) });
    panelLeft = at.left; panelTop = at.top; panelMax = at.maxHeight;
  }
  function close() { open = false; trigger?.focus(); }
  // A click outside only closes this: it must not also play the song row underneath.
  $effect(() => open && !phone && popover ? dismissable(popover, { onDismiss: () => { open = false; }, back: false, restoreFocus: () => trigger }).destroy : undefined);
  $effect(() => {
    if (phone || !popover || typeof popover.showPopover !== "function") return;
    floating = true;
    if (!open) {
      popover.hidePopover();
      return;
    }
    popover.showPopover();
    const scroller = popover.querySelector<HTMLElement>(".list-option-controls");
    const footer = scroller?.querySelector<HTMLElement>(".fp-footer");
    const measure = () => {
      positionPopover();
      // Keep keyboard focus and scrollIntoView above the sticky, wrapping count and reset row.
      if (scroller && footer) scroller.style.scrollPaddingBlockEnd = `${footer.offsetHeight + 4}px`;
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(popover);
    if (footer) observer.observe(footer);
    return () => observer.disconnect();
  });
  // The docked bar renders in the app header, which can update before this page's own block is torn down: it reads
  // snapshots, refreshed only while this component is alive, never the page's props directly.
  let shownCount = $state<number | undefined>(undefined);
  let shownName = $state(""), shownAria = $state<string | undefined>(undefined), shownActive = $state(0);
  $effect.pre(() => { try { shownCount = resultCount; } catch { /* The page is being torn down: keep the last count. */ } shownName = listName; shownAria = ariaLabel; shownActive = badge; });
  const label = $derived(`Filter ${shownName}`);
  // The placeholder names the list and its size ("Filter 312 tracks…") so it never reads as the main search.
  // A long list loads in pages: name its whole size, not the rows loaded so far.
  const listSize = $derived(typeof shownCount === "number" ? Math.max(shownCount, totalCount ?? 0) : 0);
  const placeholder = $derived(listSize > 0 ? `Filter ${formatCount(listSize, noun)}…` : `Filter ${shownName}…`);
  let focused = $state(false);
  let inputEl = $state<HTMLInputElement>();
  // A bar too narrow for the whole placeholder says "Filter…" instead of cutting it mid-word; the full text then names the field.
  let narrow = $state(false);
  $effect(() => {
    const input = inputEl, text = placeholder;
    if (!input || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      const context = input.clientWidth ? document.createElement("canvas").getContext("2d") : null;
      if (!context) return;
      const style = getComputedStyle(input);
      context.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
      narrow = context.measureText(text).width > input.clientWidth;
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(input);
    return () => observer.disconnect();
  });
  // On a phone the field is always a visible compact field in the toolbar row; focusing it takes the full row.
  const active = $derived(Boolean(value));
  const countLabel = $derived(typeof shownCount === "number" ? (typeof totalCount === "number" ? `${shownCount} of ${totalCount}` : `${shownCount} found`) : "");
  const dockId = Symbol("list-header");
  // The bar lives in the page, directly below the banner/heading. It is sticky there, and only once it is pinned at the
  // top of its scroller (its natural position has scrolled out of view) does it move into the app header row (wide
  // layouts); scrolling back returns it. The spacer keeps the page height unchanged while docked.
  let barEl = $state<HTMLElement>();
  let spacerEl = $state<HTMLElement>();
  let scrolledAway = $state(false);
  let barHeight = $state(0);
  // A bar that sits above its scroller (not inside it) leaves no gap when docked: the spacer only keeps the place of a bar that scrolls with the page.
  let scrollsWithPage = $state(true);
  let fixedScrollTop = 0;
  // Below this the app header has no room for the bar beside its buttons; a second row there would push the list down.
  const DOCK_MIN_WIDTH = 600;
  function scrollParent(node: HTMLElement): HTMLElement | null {
    for (let parent = node.parentElement; parent; parent = parent.parentElement) {
      if (/(auto|scroll|overlay)/.test(getComputedStyle(parent).overflowY)) return parent;
    }
    return null;
  }
  // The element that sticks (the bar, or a padded `.sticky-toolbar` wrapper around it) and where its top edge stops, in
  // px below the scroller's top edge. Pages wrap the bar differently, so this is read from the DOM, not assumed.
  let sticky: { el: HTMLElement; stop: number } | null = null;
  function findSticky(bar: HTMLElement, root: HTMLElement | null) {
    // The outermost sticky element wins: the bar is itself sticky inside a sticky toolbar wrapper, and the wrapper is what pins.
    let found: HTMLElement | null = null;
    for (let node: HTMLElement | null = bar; node && node !== root; node = node.parentElement) {
      if (getComputedStyle(node).position === "sticky") found = node;
    }
    if (!found) return null;
    const padding = root ? parseFloat(getComputedStyle(root).paddingTop) || 0 : 0;
    return { el: found, stop: (parseFloat(getComputedStyle(found).top) || 0) + padding };
  }
  // Pinned = scrolled so far that the bar is at (or past) the place where it would stick. This works whether the page
  // wraps the bar in a padded sticky toolbar (the bar itself is then never clipped) or sticks the bar directly. When the
  // bar is not inside a scroller at all (a fixed bar above a sibling `.track-scroll`), any scrolled sibling pins it.
  $effect(() => {
    if (!dock || phone) { scrolledAway = false; return; }
    const anchor = scrolledAway ? spacerEl : barEl;
    if (!anchor) return;
    const root = scrollParent(anchor);
    scrollsWithPage = Boolean(root);
    if (!scrolledAway && barEl) sticky = findSticky(barEl, root);
    let frame = 0;
    const evaluate = () => {
      frame = 0;
      // Moving the snippet replaces its DOM. Keep the input (including IME
      // and selection) and all its controls alive until focus leaves the bar.
      if (barEl?.contains(document.activeElement)) return;
      // Undocked, the sticky element is measured; docked, the spacer (or its wrapper, now static) holds the same place.
      const el = !sticky || sticky.el === barEl || !sticky.el.isConnected ? anchor : sticky.el;
      if (!el) return;
      const stuckAt = sticky?.stop ?? 0;
      let pinned: boolean;
      if (root) {
        pinned = root.scrollTop > 0 && el.getBoundingClientRect().top - root.getBoundingClientRect().top <= stuckAt + 1;
      } else {
        pinned = fixedScrollTop > 0;
      }
      if ((anchor.closest("main")?.clientWidth || Infinity) <= DOCK_MIN_WIDTH) pinned = false;
      if (pinned && !scrolledAway) { barHeight = barEl?.offsetHeight ?? barHeight; scrolledAway = true; }
      else if (!pinned && scrolledAway) scrolledAway = false;
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(evaluate); };
    const onAnyScroll = (event: Event) => {
      const source = event.target;
      if (!(source instanceof HTMLElement) || source.contains(anchor)) return;
      const scope = anchor.closest("section, .track-area, .workspace, main");
      if (!scope || !scope.contains(source)) return;
      fixedScrollTop = source.scrollTop;
      schedule();
    };
    const scroller: HTMLElement | Window = root ?? window;
    scroller.addEventListener("scroll", schedule, { passive: true });
    if (!root) document.addEventListener("scroll", onAnyScroll, { capture: true, passive: true });
    const bar = barEl;
    const onFocusOut = (event: FocusEvent) => {
      if (!(event.relatedTarget instanceof Node && bar?.contains(event.relatedTarget))) schedule();
    };
    bar?.addEventListener("focusout", onFocusOut);
    // Opening a side panel or collapsing the sidebar changes the available dock width
    // without resizing the window.
    const main = anchor.closest("main");
    const observer = main && typeof ResizeObserver !== "undefined" ? new ResizeObserver(schedule) : null;
    if (main) observer?.observe(main);
    window.addEventListener("resize", schedule);
    schedule();
    return () => {
      if (frame) cancelAnimationFrame(frame);
      scroller.removeEventListener("scroll", schedule);
      document.removeEventListener("scroll", onAnyScroll, true);
      bar?.removeEventListener("focusout", onFocusOut);
      observer?.disconnect();
      window.removeEventListener("resize", schedule);
    };
  });
  $effect(() => {
    if (!dock || phone || !scrolledAway) return;
    return claimHeaderDock(dockId, bar) ?? undefined;
  });
  const docked = $derived(dock && !phone && scrolledAway && headerDock.owner === dockId);
  const countDescriptionId = $props.id();
</script>

<svelte:window onresize={positionPopover} onscroll={positionPopover} />

{#snippet field()}
<div class="list-header-filter" class:active class:focused data-testid="list-filter">
    <span class="filter-funnel" aria-hidden="true">
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round"><path d="M3 5h18l-7 8v6l-4-2v-4z" /></svg>
    </span>
    <input class="list-header-search" type="search" bind:this={inputEl} bind:value placeholder={narrow ? "Filter…" : placeholder} aria-label={shownAria ?? (narrow ? placeholder.slice(0, -1) : label)} autocomplete="off" oninput={() => oninput?.()}
      onfocus={() => { focused = true; }} onblur={() => { focused = false; }}
      onkeydown={event => {
        // Restore the toolbar before the browser chooses the next tab stop.
        if (phone && event.key === "Tab") flushSync(() => { focused = false; });
        if (event.key === "Escape" && value) { event.preventDefault(); value = ""; event.stopPropagation(); oninput?.(); }
      }} />
    {#if active}
      <span class="filter-count" aria-live="polite">
        {#if countLabel}<span class="filter-count-label">{countLabel}</span><span class="filter-count-sep" aria-hidden="true">·</span>{/if}
        <button type="button" class="filter-clear" aria-label="Clear filter" onmousedown={event => event.preventDefault()} onclick={() => { value = ""; oninput?.(); inputEl?.focus(); }}>✕</button>
      </span>
    {/if}
  </div>
{/snippet}

{#snippet filterControls()}
  {#if panelField}<div class="list-header-sheet-field">{@render field()}</div>{/if}
  {#if spec && filter}
    <div class="list-option-controls"><FilterPanel noDefaults={compact} {spec} {sourceControls} hideSort={hasSort} bind:filter={() => spec.apply ? draft ?? filter! : filter!, next => { if (spec.apply) draft = next; else filter = next; }} count={shownCount} {noun} onchange={spec.apply ? undefined : filterChanged} onApply={spec.apply ? applyDraft : undefined} externalActive={activeCount > 0} onExternalReset={onClear} children={panelExtra} /></div>
  {:else if options}
    <div class="list-option-controls">{@render options()}</div>
  {/if}
{/snippet}

{#snippet bar()}
<div class="list-header" class:docked class:compact class:with-actions={Boolean(actions)} role={compact ? "group" : "search"} data-testid="list-header" bind:this={barEl}>
{#if leading}<div class="list-header-lead">{@render lead?.()}</div>{:else if !compact}{@render field()}{/if}
  {@render actions?.()}
  {#if hasSort && spec && filter}
    <SortMenu label={sortName} showOrder={sortText} options={spec.sorts!.map(sort => ({ id: sort.id, label: sort.label ?? sortLabel(spec, sort.id), disabled: sort.disabled, fixed: sort.fixed }))} disabled={spec.sorts!.every(sort => sort.disabled)} field={filter.sort} dir={filter.dir} defaultField={spec.defaultSort ?? spec.sorts![0]?.id} defaultDir={spec.defaultDir ?? "asc"}
      onchange={(field, dir) => { filter = { ...filter!, sort: field, dir }; filterChanged(filter); }} />
  {/if}
  {#if hasOptions}
    <span class="list-header-tools">
      <button type="button" class="icon-button list-header-options" class:active={shownActive > 0} aria-label={compact && !fieldInPanel ? shownAria ?? panelName : panelName} aria-describedby={shownActive > 0 ? countDescriptionId : undefined} aria-haspopup="dialog" aria-expanded={open} bind:this={trigger} onclick={() => { open = !open; if (open) onOptionsOpen?.(); }}>
        <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M4 7h16M7 12h10M10 17h4" /></svg>
      </button>
      {#if compact && shownActive > 0}<span class="list-header-badge" aria-hidden="true">{shownActive}</span>{/if}
      {#if shownActive > 0}<span class="sr-only" id={countDescriptionId}>{shownActive} active {shownActive === 1 ? "filter" : "filters"}</span>{/if}
      {#if !phone}
        <div class="list-header-popover" class:floating bind:this={popover} popover="manual" role="dialog" aria-label={panelName} hidden={!open}
          style:top={floating ? `${panelTop}px` : undefined} style:left={floating ? `${panelLeft}px` : undefined} style:max-height={floating && panelMax ? `${panelMax}px` : undefined}>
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
{#if !docked}{@render bar()}{:else}<div class="list-header-spacer" bind:this={spacerEl} style:height="{scrollsWithPage ? barHeight : 0}px" aria-hidden="true"></div>{/if}
{#if open && phone && hasOptions}<PhoneSheet label={panelName} title={spec && filter ? "Filter" : "Sort & filter"} onClose={close} closeLabel="Done" closeX footer={!spec} fit={Boolean(spec)} onClear={spec ? undefined : onClear}>{@render filterControls()}</PhoneSheet>{/if}

<style>
  .list-header { position: sticky; top: 0; z-index: 4; background: var(--list-bar-bg, var(--base, var(--surface))); display: flex; align-items: center; gap: 6px; width: 100%; min-width: 0; box-sizing: border-box; }
  .list-header-spacer { position: static; flex: none; width: 100%; }
  .list-header.compact { position: static; width: auto; flex: none; justify-content: flex-end; background: none; }
  /* The negative margin keeps the header as tall as it is without the bar: docking must not move the list. */
  .list-header.docked { position: static; z-index: auto; flex: 1 1 auto; margin-block: -4px; background: none; }
  /* The Back button comes first on every list page, wherever the page's trailing actions put it. */
  .list-header > :global(.mobile-list-back) { order: -1; }
  /* The in-list filter is a quiet single line (funnel, no box, underline on focus), unlike the main search field. */
  .list-header-filter { flex: 1 1 auto; min-width: 0; display: flex; align-items: center; gap: 6px; min-height: 40px; box-sizing: border-box; padding-inline: 4px; border-bottom: 1px solid color-mix(in srgb, var(--muted) 35%, transparent); color: var(--muted); }
  .list-header-sheet-field { min-width: 0; padding-bottom: 12px; }
  .list-header-filter.focused { border-bottom-color: var(--accent); }
  .list-header-filter.active { border-bottom-color: var(--accent); background: color-mix(in srgb, var(--accent) 9%, transparent); color: var(--text); }
  .filter-funnel { flex: none; display: grid; place-items: center; width: 24px; height: 24px; min-height: 0; padding: 0; border: 0; background: transparent; color: inherit; pointer-events: none; }
  .list-header-lead { flex: 1 1 auto; min-width: 0; }
  .list-header-search { flex: 1 1 auto; min-width: 0; min-height: 36px; box-sizing: border-box; border: 0; border-radius: 0; background: transparent; box-shadow: none; outline: none; padding: 0; font-size: .85rem; color: var(--text); -webkit-appearance: none; appearance: none; }
  .list-header-search::placeholder { color: var(--muted); opacity: .85; }
  .list-header-search::-webkit-search-cancel-button { display: none; }
  .filter-count { flex: none; display: inline-flex; align-items: center; gap: 6px; padding-inline-end: 4px; overflow: visible; font-size: .75rem; color: var(--accent); white-space: nowrap; }
  .filter-clear { min-width: 24px; min-height: 24px; padding: 0; border: 0; background: transparent; color: inherit; cursor: pointer; }
  .list-header-tools { position: relative; flex: none; }
  .list-header-options { --btn-height: 44px; position: relative; height: 44px; }
  .list-header-options[aria-expanded="true"] { background: var(--button-down); }
  .list-header-options.active { color: var(--accent); border-color: var(--accent); }
  .list-header-badge { position: absolute; top: -5px; right: -5px; display: grid; place-items: center; min-width: 18px; height: 18px; border-radius: 9px; background: var(--accent); color: var(--accent-ink); font-size: 11px; font-weight: 700; pointer-events: none; }
  .list-header-popover[hidden] { display: none; }
  .list-header-popover { position: absolute; z-index: 30; top: 100%; right: 0; display: flex; flex-direction: column; gap: 8px; width: min(22rem, calc(100vw - 16px)); max-height: min(32rem, calc(100dvh - 16px)); padding: 10px; box-sizing: border-box; background: var(--panel, #1b1d20); color: var(--text); border: 1px solid var(--border, #383d43); border-radius: var(--preset-corner, 8px); }
  .list-header-popover.floating { position: fixed; inset: auto; margin: 0; overflow: hidden; }
  .list-option-controls { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; min-width: 0; padding: 2px; }
  .list-header-popover .list-option-controls { min-height: 0; overflow: auto; scrollbar-gutter: stable; padding-inline-end: 8px; }
  .list-option-controls :global(label:not(:has(input[type="checkbox"]))) { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px; min-width: 0; margin: 0; white-space: normal; }
  .list-option-controls :global(label:has(input[type="checkbox"])) { display: flex; align-items: center; gap: 8px; min-height: 36px; margin: 0; }
  .list-option-controls :global(input:not([type="checkbox"])), .list-option-controls :global(select) { min-width: 0; max-width: 100%; }
  /* Phone: a compact boxed field sits in the toolbar row (back, field, sort, more); focusing it takes the whole row. */
  @media (max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .list-header-filter { min-width: 7rem; min-height: 40px; padding-inline: 10px; border: 1px solid color-mix(in srgb, var(--muted) 35%, transparent); border-radius: var(--preset-corner, 20px); background: color-mix(in srgb, var(--muted) 10%, transparent); }
    .list-header-filter.focused, .list-header-filter.active { border-color: var(--accent); }
    .list-header:has(.list-header-filter.focused) > :not(.list-header-filter) { display: none; }
    /* Page actions take a button's width: the field drops its funnel so the placeholder stays readable at 360 px. */
    .list-header.with-actions { gap: 2px; }
    .list-header.with-actions .filter-funnel { display: none; }
  }
  /* The count and Reset stay in view; the sections above them scroll. */
  .list-header-popover :global(.fp-footer) { position: sticky; bottom: -2px; padding-bottom: 2px; background: var(--panel, #1b1d20); }
  .list-option-footer { display: flex; gap: 8px; justify-content: flex-end; border-top: 1px solid var(--line); padding-top: 8px; }
  @media (max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .list-option-controls :global(select), .list-option-controls :global(input:not([type="checkbox"])), .list-option-controls :global(button) { min-height: 44px; font-size: 1rem; }
    .list-option-controls :global(label:has(input[type="checkbox"])) { min-height: 44px; }
  }
</style>
