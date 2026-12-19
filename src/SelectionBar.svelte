<script lang="ts">
  // The shared multi-select bar for every track list, wide and phone: "N selected" with Cancel always visible, the
  // standard actions (icon + label, wrapping instead of scrolling), and a "More" button that opens the same ActionSheet
  // as a row menu (popover on desktop, bottom sheet on phone), so nothing is clipped. Wording, order and icons come from
  // track-actions.ts.
  import { OVERFLOW_ACTIONS, PRIMARY_ACTIONS, TRACK_ACTIONS, selectionActionGroups, type TrackActionId } from "./lib/track-actions";
  import MenuIcon from "./MenuIcon.svelte";
  import HeartIcon from "./HeartIcon.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  let { count, actions, onCancel, compact = false, hint = "", removeLabel = "Remove", labels = {} }: {
    count: number;
    /** Handlers for the actions this list supports; absent = not offered. */
    actions: Partial<Record<TrackActionId, () => void | Promise<void>>>;
    onCancel?: () => void;
    compact?: boolean;
    hint?: string;
    /** Wording for the remove action where it applies ("Remove from playlist", "Remove from queue"). */
    removeLabel?: string;
    /** Per-selection wording for an action (for example the Soulseek share/stop-sharing label). */
    labels?: Partial<Record<TrackActionId, string>>;
  } = $props();
  // Stable hooks older tests and automation use.
  const LEGACY: Partial<Record<TrackActionId, string>> = { playlist: "add-selected", queue: "queue-selected", invert: "invert-selection", selectAll: "select-all-rows" };
  let menuOpen = $state(false);
  let moreButton = $state<HTMLButtonElement>();
  let anchorRect = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  const spec = (id: TrackActionId) => TRACK_ACTIONS.find(action => action.id === id)!;
  const primary = $derived(PRIMARY_ACTIONS.filter(id => actions[id]));
  const overflow = $derived(OVERFLOW_ACTIONS.filter(id => actions[id]));
  const groups = $derived(selectionActionGroups(overflow, actions, { removeLabel, labels, needsSelection: !count, classes: LEGACY }));
  function run(id: TrackActionId) { void actions[id]?.(); }
  function openMore() {
    const box = moreButton?.getBoundingClientRect();
    anchorRect = box ? { left: box.left, top: box.top, right: box.right, bottom: box.bottom } : null;
    menuOpen = true;
  }
</script>
<div class="selection-bar" class:compact role="toolbar" aria-label="Track selection">
  <span class="selection-count" role="status">{count ? `${count} selected` : hint || "None selected"}</span>
  {#if count && primary.length}
    <div class="selection-actions">
      {#each primary as id (id)}
        <button type="button" class={`selection-action action-${id} ${LEGACY[id] ?? ""}`} title={labels[id] ?? spec(id).label} aria-label={labels[id] ?? spec(id).label} onclick={() => run(id)}>
          {#if id === "like"}<HeartIcon />{:else}<MenuIcon name={spec(id).icon} />{/if}<span class="selection-label" aria-hidden="true">{compact ? spec(id).shortLabel : labels[id] ?? spec(id).label}</span>
        </button>
      {/each}
    </div>
  {/if}
  {#if overflow.length}
    <button type="button" bind:this={moreButton} class="selection-action action-more" aria-haspopup="dialog" aria-expanded={menuOpen} aria-label="More selection actions" title="More actions" onclick={openMore}><MenuIcon name="more" /><span class="selection-label" aria-hidden="true">More</span></button>
  {/if}
  {#if onCancel}<button type="button" class="selection-action cancel-selection" onclick={onCancel}><MenuIcon name="close" /><span class="selection-label">Cancel</span></button>{/if}
</div>
{#if menuOpen}
  <ActionSheet class="track-menu selection-menu" label="More selection actions" title={count ? `${count} selected` : "Selection"} closeLabel="Close selection actions" {anchorRect} anchorAlign="end" {groups} onClose={() => menuOpen = false} />
{/if}
<style>
  /* Count, More and Cancel share the first line (Cancel is always visible); the actions wrap onto the next line(s). */
  .selection-bar { display: flex; align-items: center; flex-wrap: wrap; gap: .3rem .35rem; padding: .3rem .4rem; border-bottom: 1px solid var(--border, #383d43); font-size: .8rem; color: var(--muted, #a3a8ae); }
  .selection-count { order: 0; flex: 1 1 auto; margin-right: .3rem; white-space: nowrap; }
  .action-more { order: 1; }
  .cancel-selection { order: 2; }
  .selection-actions { order: 3; display: flex; flex-wrap: wrap; gap: .35rem; flex: 1 0 100%; min-width: 0; }
  .selection-action { display: inline-flex; align-items: center; gap: .35rem; }
  .selection-bar.compact { position: sticky; bottom: 0; /* the scroller ends above the mini-player, so the bar sits right above it */ background: var(--panel, #1b1d20); z-index: 5; }
  .selection-bar.compact .selection-actions { display: grid; grid-template-columns: repeat(auto-fit, minmax(3.6rem, 1fr)); }
  .selection-bar.compact .selection-action { min-height: 44px; }
  .selection-bar.compact .selection-actions .selection-action { flex-direction: column; justify-content: center; gap: 2px; font-size: .68rem; }
  .selection-bar.compact > .selection-action { min-width: 44px; justify-content: center; }
</style>
