<script lang="ts">
  import type { PlaybackArtworkMode, PlaybackTitleMode } from "./lib/playback-display";

  let { titleMode, artworkMode, onTitleModeChange, onArtworkModeChange, allowSideBySide = false }: {
    titleMode: PlaybackTitleMode;
    artworkMode: PlaybackArtworkMode;
    onTitleModeChange?: (mode: PlaybackTitleMode) => void;
    onArtworkModeChange?: (mode: PlaybackArtworkMode) => void;
    allowSideBySide?: boolean;
  } = $props();
</script>

{#if onTitleModeChange}
  <div class="choice-group" role="group" aria-label="Title display">
    <strong>Title</strong>
    <button class="dropdown-option" type="button" aria-pressed={titleMode === "current"} onclick={() => onTitleModeChange?.("current")}>Current chapter or detected track</button>
    <button class="dropdown-option" type="button" aria-pressed={titleMode === "full"} onclick={() => onTitleModeChange?.("full")}>Full video or set</button>
  </div>
{/if}
{#if onArtworkModeChange}
  <div class="choice-group" role="group" aria-label="Artwork display">
    <strong>Artwork</strong>
    <button class="dropdown-option" type="button" aria-pressed={artworkMode === "set"} onclick={() => onArtworkModeChange?.("set")}>Set artwork</button>
    <button class="dropdown-option" type="button" aria-pressed={artworkMode === "detected"} onclick={() => onArtworkModeChange?.("detected")}>Detected track artwork</button>
    {#if allowSideBySide}<button class="dropdown-option" type="button" aria-pressed={artworkMode === "both"} onclick={() => onArtworkModeChange?.("both")}>Side by side</button>{/if}
  </div>
{/if}

<style>
  .choice-group { display: grid; gap: 2px; min-width: 0; }
  .choice-group + .choice-group { border-top: 1px solid var(--line); padding-top: .25rem; margin-top: .25rem; }
  strong { padding: .35rem .5rem .15rem; color: var(--muted); font-size: .78rem; }
  .dropdown-option { text-align: left; padding: .45rem .5rem; }
  .dropdown-option[aria-pressed="true"] { color: var(--accent); }
</style>
