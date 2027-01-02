<script lang="ts">
  // The one phone filter window, for Search and every discovery page: same title, x and Done, and Reset while
  // something is set. Content order: text filter, sort, filters, then sources and the rest.
  import type { Snippet } from "svelte";
  import PhoneSheet from "./PhoneSheet.svelte";

  let { onClose, onReset, panel = false, children }: { onClose: () => void; /** Given only while something is set. */ onReset?: () => void;
    /** The content is the shared filter panel: the window looks like a list's, and Reset is the panel's. */
    panel?: boolean; children: Snippet } = $props();
</script>

{#if panel}
  <PhoneSheet label="Filter" title="Filter" closeX closeLabel="Done" footer={false} fit {onClose}>{@render children()}</PhoneSheet>
{:else}
  <PhoneSheet label="Filters" title="Filters" closeX closeLabel="Done" onClear={onReset} clearLabel="Reset" {onClose}>
    <div class="filter-window">{@render children()}</div>
  </PhoneSheet>
{/if}

<style>
  .filter-window { display: grid; gap: 12px; min-width: 0; padding-block-start: 4px; }
  /* The window has one Reset, beside Done; a panel inside keeps only its "use for all lists" link. */
  .filter-window :global(:is(.fp-reset, .fp-count)), .filter-window :global(.fp-footer:not(:has(.fp-link))) { display: none; }
  /* A page may size its own select to its contents; in the window it takes the row. */
  .filter-window :global(label:has(> select)) { width: 100%; }
  .filter-window :global(label > select) { width: 100%; }
  .filter-window :global(.section-switcher button) { width: auto; flex: 1 0 auto; }
</style>
