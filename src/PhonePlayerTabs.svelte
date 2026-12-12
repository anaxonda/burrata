<script lang="ts">
  import type { Snippet } from "svelte";
  type Tab = "queue" | "lyrics" | "info";
  let { active, select, children }: {
    active: Tab | null;
    select: (tab: Tab | null) => void;
    children: Snippet;
  } = $props();
  const labels = { queue: "Queue", lyrics: "Lyrics", info: "Track info" };
  const tabs = Object.keys(labels) as Tab[];
  function navigate(event: KeyboardEvent, index: number) {
    const offset = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
    if (!offset) return;
    event.preventDefault();
    const next = tabs[(index + offset + tabs.length) % tabs.length]!;
    select(next);
    document.getElementById("np-" + next)?.focus();
  }
</script>

<div class="phone-player-tabs">
  <div role="tablist" aria-label="Now Playing">
    {#each tabs as tab, index}
      <button type="button" id={"np-" + tab} role="tab" aria-selected={active === tab}
        tabindex={(active ?? tabs[0]) === tab ? 0 : -1} aria-controls="np-panel"
        onkeydown={event => navigate(event, index)}
        onclick={() => select(active === tab ? null : tab)}>{labels[tab]}</button>
    {/each}
  </div>
  <div id="np-panel" role="tabpanel" aria-labelledby={active ? "np-" + active : undefined} hidden={!active}>
    {#if active}{@render children()}{/if}
  </div>
</div>

<style>
  .phone-player-tabs {
    position: fixed; z-index: 59; inset: var(--np-stage) 0 auto;
    height: var(--np-tabs); display: flex; flex-direction: column; background: var(--surface);
  }
  [role="tablist"] { display: flex; flex: none; }
  button { flex: 1; height: 48px; background: transparent; border: none; border-radius: 0; }
  button[aria-selected="true"] { color: var(--accent); box-shadow: inset 0 -3px var(--accent); }
  [role="tabpanel"] { min-height: 0; flex: 1; overflow: auto; overscroll-behavior: contain; }
</style>
