<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import { restoreFocusTo } from "./lib/restore-focus";
  import type { Snippet } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import type { ActionEntry, ActionGroup } from "./lib/track-actions";
  import type { MenuIconName } from "./lib/menu-icon";
  import type { MenuAnchorRect } from "./lib/menu-geometry";

  export type OverflowItem = {
    id: string; label: string; icon?: string; onSelect: () => void;
    pressed?: boolean; disabled?: boolean; keepOpen?: boolean;
  };
  let { items, volume, extra: ownExtra, label = "More playback controls" }: {
    items: OverflowItem[];
    volume?: { value: number; disabled?: boolean; onInput: (value: number) => void };
    extra?: Snippet; label?: string;
  } = $props();
  let open = $state(false);
  let trigger: HTMLButtonElement | undefined = $state();
  let anchorRect = $state<MenuAnchorRect | null>(null);

  // The playbar controls shown as the shared action sheet (popover on desktop, bottom sheet on phone).
  const ICONS: Record<string, MenuIconName> = {
    shuffle: "shuffle", autoplayRadio: "radio", previous: "undo", repeat: "retry", waveform: "list-check", fullscreen: "window",
    heart: "heart", queue: "queue", lyrics: "note", info: "info", downloadHere: "download", previousBookmark: "bookmark", nextBookmark: "bookmark", addBookmark: "bookmark",
    display: "invert", partyScreen: "device", songRadio: "radio", liveVersions: "album", identifySong: "search", moreInfo: "info", openMpv: "external", showFile: "folder-open", downloadTrack: "download",
  };
  const groups = $derived<ActionGroup[]>([{
    id: "play", title: label,
    entries: items.map((item): ActionEntry => ({
      id: item.id, label: item.label, icon: ICONS[item.id] ?? "more", destructive: false, primary: false, disabled: Boolean(item.disabled),
      pressed: item.pressed, filled: item.id === "heart" ? item.pressed : undefined, keepOpen: item.keepOpen, className: "player-overflow-item", run: item.onSelect,
    })),
  }]);
  function close() { open = false; restoreFocusTo(trigger); }
  function toggle() {
    if (open) { close(); return; }
    anchorRect = trigger?.getBoundingClientRect() ?? null;
    open = true;
  }
</script>

<div class="player-overflow">
  <button bind:this={trigger} type="button" class="player-overflow-trigger" aria-label={label} title={label}
    aria-haspopup="dialog" aria-expanded={open} onclick={toggle}><MenuIcon name="more" /></button>
  {#if open}
    <ActionSheet class="player-overflow-menu" {label} title={label} closeLabel="Close playback controls" {anchorRect} {groups} onClose={close}>
      {#snippet extra()}
        {#if volume}
          <label class="player-overflow-volume sheet-row">
            <span class="player-overflow-icon" aria-hidden="true">◖))</span>
            <input style:min-height="28px" type="range" min="0" max="1" step="0.01" value={volume.value} disabled={volume.disabled} aria-label="Volume"
              oninput={(event) => volume.onInput(Number(event.currentTarget.value))} />
          </label>
        {/if}
        <div class="player-overflow-extra">{@render ownExtra?.()}</div>
      {/snippet}
    </ActionSheet>
  {/if}
</div>

<style>
  .player-overflow { position:relative; flex:0 0 auto; }
  .player-overflow-trigger { display:grid; place-items:center; min-width:36px; width:36px; height:36px; padding:0; border:0; border-radius:var(--preset-corner, 8px); background:transparent; color:var(--muted); font-size:20px; line-height:1; cursor:pointer; }
  .player-overflow-trigger:hover, .player-overflow-trigger[aria-expanded="true"] { background:var(--raised); color:var(--accent); }
  .player-overflow-trigger:focus-visible { outline:2px solid var(--accent); outline-offset:2px; }
  :global(.player-overflow-item[aria-pressed="true"]) { color:var(--accent); background:var(--raised); }
  .player-overflow-icon { flex:0 0 24px; text-align:center; font-size:15px; }
  .player-overflow-volume { display:flex; align-items:center; gap:10px; min-height:36px; padding:4px 10px; color:var(--muted); }
  .player-overflow-volume input { flex:1 1 auto; min-width:0; margin:0; }
  .player-overflow-extra:has(:global(*)) { margin-top:4px; padding-top:6px; border-top:1px solid var(--line); }
</style>
