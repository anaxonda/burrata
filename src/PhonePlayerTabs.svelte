<script lang="ts">
  import type { Snippet } from "svelte";
  type Tab = "queue" | "lyrics" | "info";
  let { lyrics = true, active, select, inert = false, children }: {
    lyrics?: boolean;
    active: Tab | null;
    select: (tab: Tab | null) => void;
    /** The tabs are faded out (hidden controls): no input. */ inert?: boolean;
    children: Snippet;
  } = $props();
  import { touchGestures } from "./lib/touch-gestures";
  const labels = { queue: "Queue", lyrics: "Lyrics", info: "Track info" };
  const tabs = $derived((Object.keys(labels) as Tab[]).filter(tab => lyrics || tab !== "lyrics"));
  /** Cover is the state with no panel open; the swipe order is Cover, Queue, Lyrics, Info. */
  const order = $derived([null, ...tabs]);
  function step(delta: 1 | -1) {
    const next = order[order.indexOf(active) + delta];
    if (next !== undefined) select(next);
  }
  const swipe = { onSwipeLeft: () => step(1), onSwipeRight: () => step(-1), threshold: 48,
    /** Rows keep their own swipe actions, and sliders and text fields keep theirs. */
    accepts: (target: EventTarget | null) => !(target instanceof Element && target.closest("article, input, textarea, select, [role='slider'], .lyrics-line")) };
  function navigate(event: KeyboardEvent, index: number) {
    const offset = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
    if (!offset) return;
    event.preventDefault();
    const next = tabs[(index + offset + tabs.length) % tabs.length]!;
    select(next);
    document.getElementById("np-" + next)?.focus();
  }
</script>

<div class="phone-player-tabs" {inert} style:--np-tab-count={tabs.length} style:--np-index={Math.max(0, tabs.indexOf(active as Tab))} class:has-panel={active !== null} use:touchGestures={swipe}>
  <div role="tablist" aria-label="Now Playing">
    <span class="np-indicator" aria-hidden="true"></span>
    {#each tabs as tab, index}
      <button type="button" id={"np-" + tab} role="tab" aria-selected={active === tab}
        tabindex={(active ?? tabs[0]) === tab ? 0 : -1} aria-controls="np-panel"
        onkeydown={event => navigate(event, index)}
        onclick={() => select(active === tab ? null : tab)}>{labels[tab]}</button>
    {/each}
  </div>
  {#if active}<button type="button" class="np-close" aria-label="Close panel, back to the cover" title="Back to the cover" onclick={() => select(null)}>
    <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>
  </button>{/if}
  <div id="np-panel" role="tabpanel" aria-labelledby={active ? "np-" + active : undefined} hidden={!active}>
    {#if active}{@render children()}{/if}
  </div>
</div>

<style>
  .phone-player-tabs {
    position: fixed; z-index: 59; inset: var(--np-stage) 0 auto;
    height: var(--np-tabs); display: flex; flex-direction: column; background: var(--surface);
  }
  [role="tablist"] { display: flex; flex: none; position: relative; }
  /* The underline follows the swipe (a third of the finger's travel, as each tab is a third of the width), then settles on the tab. */
  .np-indicator { position: absolute; left: 0; bottom: 0; width: calc(100% / var(--np-tab-count)); height: 3px; background: var(--accent); opacity: 0; pointer-events: none;
    transform: translate3d(calc(var(--np-index, 0) * 100% - var(--swipe-x, 0px) / var(--np-tab-count)), 0, 0); transition: transform 220ms cubic-bezier(0.2, 0, 0, 1), opacity 120ms; }
  .has-panel .np-indicator { opacity: 1; }
  :global([data-swipe]) .np-indicator { transition: none; }
  [role="tabpanel"] { transform: translate3d(calc(var(--swipe-x, 0px) * 0.35), 0, 0); transition: transform 220ms cubic-bezier(0.2, 0, 0, 1); }
  :global([data-swipe]) [role="tabpanel"] { transition: none; }
  @media (prefers-reduced-motion: reduce) { .np-indicator, [role="tabpanel"] { transition: none; } }
  /* Landscape has no mini bar to tap for "back to the cover": the panel carries its own close button, and the open tab toggles too. */
  .np-close { display: none; }
  @media (orientation: landscape) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .has-panel [role="tablist"] { padding-right: 56px; }
    .np-close { display: flex; position: absolute; top: 0; right: calc(4px + var(--sai-right)); z-index: 2; flex: none; width: 52px; height: 48px; align-items: center; justify-content: center; color: var(--text); }
  }
  button { flex: 1; height: 48px; background: transparent; border: none; border-radius: 0; }
  button[aria-selected="true"] { color: var(--accent); }
  [role="tabpanel"] { min-height: 0; flex: 1; overflow: auto; overscroll-behavior: contain; }
</style>
