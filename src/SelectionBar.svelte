<script lang="ts">
  // The shared multi-select bar for every track list: "N selected", the standard actions in the standard order
  // (only those the list supports), a ⋯ menu for the rest, and Cancel. Wording and order come from track-actions.ts.
  import { OVERFLOW_ACTIONS, PRIMARY_ACTIONS, TRACK_ACTIONS, type TrackActionId } from "./lib/track-actions";
  import MenuIcon from "./MenuIcon.svelte";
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
  let menuOpen = $state(false);
  const spec = (id: TrackActionId) => TRACK_ACTIONS.find(action => action.id === id)!;
  const primary = $derived(PRIMARY_ACTIONS.filter(id => actions[id]));
  const overflow = $derived(OVERFLOW_ACTIONS.filter(id => actions[id]));
  // Stable hooks older tests and automation use.
  const LEGACY: Partial<Record<TrackActionId, string>> = { playlist: "add-selected", queue: "queue-selected", invert: "invert-selection", selectAll: "select-all-rows" };
  const needsSelection = (id: TrackActionId) => id !== "selectAll" && id !== "invert";
  function run(id: TrackActionId) { menuOpen = false; void actions[id]?.(); }
</script>
<div class="selection-bar" class:compact role="toolbar" aria-label="Track selection">
  <span class="selection-count" role="status">{count ? `${count} selected` : hint || "None selected"}</span>
  {#each count ? primary : [] as id (id)}
    <button type="button" class={`selection-action action-${id} ${LEGACY[id] ?? ""}`} title={spec(id).label} aria-label={spec(id).label} onclick={() => run(id)}>
      {#if compact}<MenuIcon name={spec(id).icon === "heart" ? "plus" : spec(id).icon} /><span class="sr-only">{spec(id).label}</span>{:else}{spec(id).label}{/if}
    </button>
  {/each}
  {#if overflow.length}
    <span class="selection-more">
      <button type="button" class="selection-action action-more" aria-haspopup="menu" aria-expanded={menuOpen} aria-label="More selection actions" onclick={() => menuOpen = !menuOpen}>⋯</button>
      {#if menuOpen}<div class="selection-menu" role="menu">
        {#each overflow as id (id)}<button type="button" role="menuitem" class={LEGACY[id] ?? ""} disabled={!count && needsSelection(id)} onclick={() => run(id)}>{id === "remove" ? removeLabel : labels[id] ?? spec(id).label}</button>{/each}
      </div>{/if}
    </span>
  {/if}
  {#if onCancel}<button type="button" class="selection-action cancel-selection" onclick={onCancel}>Cancel</button>{/if}
</div>
<style>
  .selection-bar { display: flex; align-items: center; gap: .35rem; flex-wrap: wrap; padding: .3rem .4rem; border-bottom: 1px solid var(--border, #383d43); font-size: .8rem; color: var(--muted, #a3a8ae); }
  .selection-count { margin-right: .3rem; white-space: nowrap; }
  .selection-bar.compact { position: sticky; bottom: 0; /* the scroller ends above the mini-player, so the bar sits right above it */ flex-wrap: nowrap; overflow-x: auto; background: var(--panel, #1b1d20); z-index: 5; }
  .selection-more { position: relative; }
  .selection-menu { position: absolute; z-index: 20; top: 100%; left: 0; min-width: 11rem; display: grid; background: var(--panel, #1b1d20); border: 1px solid var(--border, #383d43); border-radius: 6px; padding: .2rem; }
  .selection-bar.compact .selection-menu { top: auto; bottom: 100%; }
  .selection-menu button { text-align: left; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
</style>
