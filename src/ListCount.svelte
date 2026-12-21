<script lang="ts">
  // The one count line ("13 tracks", "200 of 3,357 albums"), placed directly under the sticky header of a list.
  // While a filter is active ListStatusLine owns the count ("312 of 1,840 tracks · 2 filters · Reset"), so this hides.
  import { listCountLabel } from "./lib/list-count";
  import { filterCount, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  let { shown, total, noun = "track", spec, filter, class: className = "", suffix = "" }: {
    shown: number; /** Only when the list is partial; omitted or equal to `shown` reads as a plain count. */ total?: number; noun?: string;
    /** When given and a filter is active, nothing renders (the status line shows the count). */ spec?: ListFilterSpec; filter?: ListFilterState; class?: string;
    /** Extra context after the count, e.g. what a differently counted neighbour holds. */ suffix?: string;
  } = $props();
  const filtered = $derived(spec && filter ? filterCount(spec, filter) > 0 : false);
</script>

{#if !filtered}<p class={`list-count ${className}`} data-testid="list-count">{listCountLabel(shown, noun, total)}{suffix}</p>{/if}

<style>
  .list-count { margin: 0; padding: 6px 8px; color: var(--muted); font-size: 12px; }
</style>
