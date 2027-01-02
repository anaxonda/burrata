<script lang="ts">
  // "312 of 1,840 tracks · 2 filters · Reset": one quiet grey line, the first item inside the scrolling list (never in
  // the sticky header). Renders nothing, and takes no height, unless a filter (not just a sort) is active.
  // A phone never has this row: the highlighted filter button says a filter is on, and Reset is in its window.
  import { listCountLabel } from "./lib/list-count";
  import { defaultState, filterCount, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { saveState } from "./lib/list-filters";
  import { isPhone } from "./lib/phone.svelte";
  let { spec, filter = $bindable(), active = 0, shown, total, noun = "track", hideCount = false, onReset, onClear }: {
    spec?: ListFilterSpec; filter?: ListFilterState; shown: number; total?: number; noun?: string; /** The page cannot count results (server-side paging): show only the filter count. */ hideCount?: boolean; onReset?: (state: ListFilterState) => void;
    /** Pages whose filters are not a list spec: how many are set, and how to clear them. */ active?: number; onClear?: () => void;
  } = $props();
  const filters = $derived(spec && filter ? filterCount(spec, filter) : active);
  const summary = $derived(`${hideCount ? "" : `${listCountLabel(shown, noun, total)} · `}${filters} ${filters === 1 ? "filter" : "filters"}`);
  function reset() {
    if (!spec) { onClear?.(); return; }
    const next = defaultState(spec); filter = next; saveState(spec, next); onReset?.(next);
  }
</script>

{#if filters > 0 && !isPhone()}
  <p class="list-status-line" data-testid="list-status-line">
    <span>{summary}</span>
    <span aria-hidden="true">·</span>
    <button type="button" onclick={reset}>Reset</button>
  </p>
{/if}

<style>
  .list-status-line { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px; margin: 0; padding: 6px 8px; color: var(--muted); font-size: 12px; }
  .list-status-line button { margin: 0; padding: 0 2px; min-height: 0; border: 0; background: none; color: inherit; font: inherit; text-decoration: underline; cursor: pointer; }
  @media (pointer: coarse) { .list-status-line button { min-height: 32px; padding: 0 8px; } }
</style>
