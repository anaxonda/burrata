<script lang="ts">
  // The ⋯ button at the end of the Search results bar: the shared menu (a popover, a bottom sheet on a phone) with the
  // result actions and the two queue switches. Switches leave the menu open.
  import ActionSheet from "./ActionSheet.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import type { ActionGroup } from "./lib/track-actions";
  let { groups, disabled = false, queueRest, onQueueRest, autoQueue, onAutoQueue }: {
    groups: readonly ActionGroup[];
    /** Nothing to do for this result type: the button keeps its place. */
    disabled?: boolean;
    /** Absent = the switch is not offered. */
    queueRest?: boolean; onQueueRest: (enabled: boolean) => void;
    autoQueue?: boolean; onAutoQueue: (enabled: boolean) => void;
  } = $props();
  const phone = $derived(isPhone());
  let anchorRect = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  let open = $state(false);
  function toggle(event: MouseEvent) {
    const box = (event.currentTarget as HTMLElement).getBoundingClientRect();
    anchorRect = { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
    open = !open;
  }
</script>

<button type="button" class="icon-button search-more" aria-label="More result actions" title="More result actions" aria-haspopup="dialog" aria-expanded={open} {disabled} onclick={toggle}><MenuIcon name="more" /></button>

{#snippet switches()}
  <div class="search-more-switches" class:separated={groups.length > 0}>
    {#if queueRest !== undefined}<label class={phone ? "sheet-row" : "search-more-row"} title="When you play a result, the remaining loaded results play after it"><span>Queue the rest of the results</span><input type="checkbox" aria-label="Play remaining loaded search results" checked={queueRest} onchange={event => onQueueRest(event.currentTarget.checked)} /></label>{/if}
    {#if autoQueue !== undefined}<label class={phone ? "sheet-row" : "search-more-row"}><span>Automatically queue newly loaded results</span><input type="checkbox" aria-label="Automatically queue newly loaded search results" checked={autoQueue} onchange={event => onAutoQueue(event.currentTarget.checked)} /></label>{/if}
  </div>
{/snippet}

{#if open}
  <ActionSheet label="More result actions" class="search-more-menu" {groups} {anchorRect} extra={switches} onClose={() => open = false} />
{/if}

<style>
  .search-more { --btn-height: 44px; flex: none; height: 44px; }
  .search-more-switches { display: grid; }
  .search-more-switches.separated { margin-top: 4px; padding-top: 4px; border-top: 1px solid var(--line); }
  /* The global label style stacks its children; a switch row is text, then the box. */
  .search-more-switches label { display: flex; flex-direction: row; align-items: center; justify-content: space-between; gap: 12px; margin: 0; text-align: left; line-height: 1.3; }
  .search-more-switches label.search-more-row { min-height: 36px; padding: 4px 8px; font-size: 13px; }
  .search-more-switches label.sheet-row { min-height: 48px; }
  input { appearance: none; -webkit-appearance: none; flex: none; display: grid; place-items: center; width: 18px; height: 18px; min-height: 0; margin: 0; padding: 0; border: 1px solid var(--line); border-radius: var(--preset-corner, 5px); background: var(--base); }
  input:checked { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); }
  input:checked::after { content: ""; width: 9px; height: 5px; margin-top: -2px; border-left: 2px solid var(--accent-ink); border-bottom: 2px solid var(--accent-ink); transform: rotate(-45deg); }
</style>
