<script lang="ts">
  // The shared multi-select bar for every track list, wide and phone: "N selected" with Cancel always visible, the
  // standard actions and a "More" button that opens the same ActionSheet as a row menu (popover on desktop, bottom sheet
  // on phone), so nothing is clipped. Wording, order and icons come from track-actions.ts. The layout follows the width
  // of the bar (container query), not the viewport: one line where it fits, otherwise a count + Cancel line over one
  // row of equal icon tiles (Download and More never orphan onto a third row). On a short (landscape phone) screen the
  // tiles drop their labels so the whole bar stays one 44px line. Buttons use the app's ghost style.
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
<div class="selection-host"><div class="selection-bar" class:compact role="toolbar" aria-label="Track selection">
  <span class="selection-count" role="status">{count ? `${count} selected` : hint || "None selected"}</span>
  {#if (count && primary.length) || overflow.length}
    <div class="selection-actions">
      {#if count}
        {#each primary as id (id)}
          <button type="button" class={`selection-action ghost action-${id} ${LEGACY[id] ?? ""}`} title={labels[id] ?? spec(id).label} aria-label={labels[id] ?? spec(id).label} onclick={() => run(id)}>
            {#if id === "like"}<HeartIcon />{:else}<MenuIcon name={spec(id).icon} />{/if}<span class="selection-label" aria-hidden="true">{compact ? spec(id).shortLabel : labels[id] ?? spec(id).label}</span>
          </button>
        {/each}
      {/if}
      {#if overflow.length}
        <button type="button" bind:this={moreButton} class="selection-action ghost action-more" aria-haspopup="dialog" aria-expanded={menuOpen} aria-label="More selection actions" title="More actions" onclick={openMore}><MenuIcon name="more" /><span class="selection-label" aria-hidden="true">More</span></button>
      {/if}
    </div>
  {/if}
  {#if onCancel}<button type="button" class="selection-action cancel-selection ghost" onclick={onCancel}><MenuIcon name="close" /><span class="selection-label">Cancel</span></button>{/if}
</div></div>
{#if menuOpen}
  <ActionSheet class="track-menu selection-menu" label="More selection actions" title={count ? `${count} selected` : "Selection"} closeLabel="Close selection actions" {anchorRect} anchorAlign="end" {groups} onClose={() => menuOpen = false} />
{/if}
<style>
  /* Wide: count, actions, Cancel on one line. */
  .selection-host { container-type: inline-size; flex: 1 1 100%; width: 100%; min-width: 0; }
  .selection-bar { display: flex; align-items: center; gap: .3rem .4rem; padding: .3rem .4rem; border-bottom: 1px solid var(--border, #383d43); font-size: .8rem; color: var(--muted, #a3a8ae); }
  .selection-count { order: 0; flex: 0 0 auto; margin-right: auto; white-space: nowrap; }
  .selection-actions { order: 1; display: flex; flex-wrap: wrap; justify-content: flex-end; align-items: center; gap: .2rem; min-width: 0; }
  .cancel-selection { order: 2; }
  .selection-action { display: inline-flex; align-items: center; justify-content: center; gap: .35rem; flex: 0 0 auto; padding-inline: 10px; }
  .selection-host:has(> .compact) { position: sticky; bottom: 0; /* the scroller ends above the mini-player, so the bar sits right above it */ background: var(--panel, #1b1d20); z-index: 5; }
  .selection-bar.compact .selection-action { min-height: 44px; }
  /* Narrow (phone portrait, the queue side panel): count + Cancel, then one row of equal tiles. */
  @container (max-width: 860px) {
    .selection-bar { flex-wrap: wrap; }
    .selection-count { flex: 1 1 auto; }
    .cancel-selection { order: 1; }
    .selection-actions { order: 2; flex: 1 0 100%; display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: 2px; }
    .selection-actions .selection-action { flex-direction: column; gap: 2px; min-height: 44px; padding-inline: 2px; font-size: .68rem; }
  }
  /* Short screens (landscape phone): icon-only, one line, labels stay in aria-label/title. */
  @media (max-height: 500px) {
    .selection-bar { flex-wrap: nowrap; }
    .selection-count { flex: 0 0 auto; margin-right: auto; }
    .cancel-selection { order: 2; }
    .selection-actions { order: 1; flex: 0 1 auto; display: flex; }
    .selection-actions .selection-action { flex-direction: row; min-width: 44px; min-height: 40px; padding-inline: 8px; }
    .selection-label { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
    .cancel-selection .selection-label { position: static; width: auto; height: auto; clip-path: none; }
  }
</style>
