<script lang="ts">
  import { dismissable } from "./lib/dismiss";
  import type { Snippet } from "svelte";

  export type OverflowItem = {
    id: string; label: string; icon?: string; onSelect: () => void;
    pressed?: boolean; disabled?: boolean; keepOpen?: boolean;
  };
  let { items, volume, extra, label = "More playback controls" }: {
    items: OverflowItem[];
    volume?: { value: number; disabled?: boolean; onInput: (value: number) => void };
    extra?: Snippet; label?: string;
  } = $props();
  let open = $state(false);
  let root: HTMLElement | undefined = $state();
  let trigger: HTMLButtonElement | undefined = $state();
  let menu: HTMLElement | undefined = $state();

  const focusables = () => [...(menu?.querySelectorAll<HTMLElement>("[role^='menuitem']:not(:disabled), input:not(:disabled)") ?? [])];
  function close(restore = true) { open = false; if (restore) trigger?.focus(); }
  function toggle() {
    open = !open;
    if (open) queueMicrotask(() => focusables()[0]?.focus());
  }
  function select(item: OverflowItem) {
    item.onSelect();
    if (!item.keepOpen) close();
  }
  function keydown(event: KeyboardEvent) {
    if (!open) return;
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close(); return; }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    // Range inputs keep Up/Down for adjusting the value.
    if (event.target instanceof HTMLInputElement && (event.key === "ArrowUp" || event.key === "ArrowDown")) return;
    const entries = focusables();
    if (!entries.length) return;
    const current = entries.indexOf(document.activeElement as HTMLElement);
    const index = event.key === "Home" ? 0 : event.key === "End" ? entries.length - 1
      : event.key === "ArrowDown" ? (current + 1) % entries.length : (current <= 0 ? entries.length - 1 : current - 1);
    event.preventDefault();
    entries[index].focus();
  }
  function focusout(event: FocusEvent) {
    const next = event.relatedTarget;
    if (open && next instanceof Node && root && !root.contains(next)) open = false;
  }
  $effect(() => {
    if (!open || !root) return;
    return dismissable(root, { onDismiss: () => { open = false; }, restoreFocus: () => trigger }).destroy;
  });
</script>

<div class="player-overflow" bind:this={root} onkeydown={keydown} onfocusout={focusout} role="presentation">
  <button bind:this={trigger} type="button" class="player-overflow-trigger" aria-label={label} title={label}
    aria-haspopup="menu" aria-expanded={open} onclick={toggle}>⋯</button>
  {#if open}
    <div bind:this={menu} class="player-overflow-menu" role="menu" aria-label={label}>
      {#each items as item (item.id)}
        <button type="button" class="player-overflow-item" data-control={item.id} disabled={item.disabled}
          role={item.pressed === undefined ? "menuitem" : "menuitemcheckbox"}
          aria-checked={item.pressed === undefined ? undefined : item.pressed}
          onclick={() => select(item)}>
          <span class="player-overflow-icon" aria-hidden="true">{item.icon ?? ""}</span>
          <span class="player-overflow-label">{item.label}</span>
        </button>
      {/each}
      {#if volume}
        <label class="player-overflow-volume">
          <span class="player-overflow-icon" aria-hidden="true">◖))</span>
          <input type="range" min="0" max="1" step="0.01" value={volume.value} disabled={volume.disabled} aria-label="Volume"
            oninput={(event) => volume.onInput(Number(event.currentTarget.value))} />
        </label>
      {/if}
      {#if extra}<div class="player-overflow-extra">{@render extra()}</div>{/if}
    </div>
  {/if}
</div>

<style>
  .player-overflow { position:relative; flex:0 0 auto; }
  .player-overflow-trigger { display:grid; place-items:center; min-width:36px; width:36px; height:36px; padding:0; border:0; border-radius:8px; background:transparent; color:var(--muted); font-size:20px; line-height:1; cursor:pointer; }
  .player-overflow-trigger:hover, .player-overflow-trigger[aria-expanded="true"] { background:var(--raised); color:var(--accent); }
  .player-overflow-trigger:focus-visible, .player-overflow-item:focus-visible { outline:2px solid var(--accent); outline-offset:2px; }
  .player-overflow-menu { position:absolute; z-index:70; right:0; bottom:calc(100% + 8px); display:grid; gap:2px; box-sizing:border-box; width:min(260px, calc(100vw - 16px)); max-height:calc(100dvh - 120px); overflow:auto; padding:6px; border:1px solid var(--line); border-radius:10px; background:var(--surface); color:var(--text); box-shadow:0 12px 40px #0006; }
  .player-overflow-item { display:flex; align-items:center; gap:10px; min-height:36px; width:100%; padding:6px 10px; border:0; border-radius:7px; background:transparent; color:inherit; font:inherit; font-size:13px; text-align:left; cursor:pointer; }
  .player-overflow-item:hover:not(:disabled) { background:var(--raised); }
  .player-overflow-item[aria-checked="true"] { color:var(--accent); background:var(--raised); }
  .player-overflow-item:disabled { opacity:.45; cursor:default; }
  .player-overflow-icon { flex:0 0 24px; text-align:center; font-size:15px; }
  .player-overflow-label { min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .player-overflow-volume { display:flex; align-items:center; gap:10px; min-height:36px; padding:4px 10px; color:var(--muted); }
  .player-overflow-volume input { flex:1 1 auto; min-width:0; margin:0; }
  .player-overflow-extra:has(:global(*)) { margin-top:4px; padding-top:6px; border-top:1px solid var(--line); }
</style>
