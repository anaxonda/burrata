<script lang="ts">
  // The one top bar for every track list: a full-width "Search in <list>" field (filters as you type) and one icon
  // button that opens sort & filter options: a bottom sheet at phone width, a popover on wide screens. The sheet never
  // holds the text query. Layout follows width only.
  import type { Snippet } from "svelte";
  import { isPhone } from "./lib/phone.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  let { value = $bindable(""), listName, options, activeCount = 0, ariaLabel, oninput }: {
    value?: string;
    /** Name of the list, used in "Search in <name>". */
    listName: string;
    /** Sort and filter controls (no text query). Omit when the list has none. */
    options?: Snippet;
    /** Non-default sort/filter settings, shown as a badge on the icon button. */
    activeCount?: number;
    /** Accessible name when it should differ from the placeholder. */
    ariaLabel?: string;
    oninput?: () => void;
  } = $props();
  const phone = $derived(isPhone());
  let open = $state(false);
  const label = $derived(`Search in ${listName}`);
</script>

<div class="list-header" role="search" data-testid="list-header">
  <input class="list-header-search" type="search" bind:value placeholder={label} aria-label={ariaLabel ?? label} autocomplete="off" oninput={() => oninput?.()}
    onkeydown={event => { if (event.key === "Escape" && value) { value = ""; event.stopPropagation(); } }} />
  {#if options}
    <span class="list-header-tools">
      <button type="button" class="btn-icon list-header-options" aria-label="Sort and filter" aria-haspopup="dialog" aria-expanded={open} onclick={() => open = !open}>
        <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M4 7h16M7 12h10M10 17h4" /></svg>
        {#if activeCount}<span class="list-header-badge" aria-hidden="true">{activeCount}</span>{/if}
      </button>
      {#if !phone}<div class="list-header-popover" role="dialog" aria-label="Sort and filter" hidden={!open}>{@render options()}</div>{/if}
    </span>
  {/if}
</div>
{#if open && phone && options}<PhoneSheet label="Sort and filter" title="Sort & filter" onClose={() => open = false}>{@render options()}</PhoneSheet>{/if}

<style>
  .list-header { position: sticky; top: 0; z-index: 4; background: var(--panel, var(--surface)); display: flex; align-items: center; gap: 6px; width: 100%; min-width: 0; box-sizing: border-box; }
  .list-header-search { flex: 1 1 auto; min-width: 0; min-height: 40px; box-sizing: border-box; }
  .list-header-tools { position: relative; flex: none; }
  .list-header-options { position: relative; display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
  .list-header-badge { position: absolute; top: 2px; right: 2px; min-width: 16px; height: 16px; border-radius: 8px; background: var(--accent); color: var(--accent-ink); font-size: 10px; line-height: 16px; text-align: center; }
  .list-header-popover[hidden] { display: none; }
  .list-header-popover { position: absolute; z-index: 30; top: 100%; right: 0; display: grid; gap: 8px; min-width: 16rem; max-width: min(24rem, 90vw); padding: 10px; background: var(--panel, #1b1d20); border: 1px solid var(--border, #383d43); border-radius: 8px; }
</style>
