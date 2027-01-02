<script lang="ts">
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";

  let { anchorRect, playerHeight, canFade = true, playing = false, alwaysFade = false, pauseAfter = null, onFade, onAlwaysFade, onPauseAfter, onClose }: {
    anchorRect: MenuAnchorRect;
    playerHeight: number;
    /** False where the device cannot turn its sound down, as on an iPhone. */
    canFade?: boolean;
    playing?: boolean;
    alwaysFade?: boolean;
    /** Whether the playing track is marked to pause after it; null when that is not offered. */
    pauseAfter?: boolean | null;
    onFade: () => void;
    onAlwaysFade: (value: boolean) => void;
    onPauseAfter: () => void;
    onClose: () => void;
  } = $props();
  function choose(action: () => void) { onClose(); action(); }
</script>

<ActionMenu label="Pause options" role="menu" class="pause-menu" {anchorRect} anchorAlign="start" {playerHeight} {onClose}>
  {#if canFade}
    <button role="menuitem" disabled={!playing} onclick={() => choose(onFade)}><span class="tick" aria-hidden="true"></span><span>Fade out and pause</span></button>
    <button role="menuitemcheckbox" aria-checked={alwaysFade} onclick={() => choose(() => onAlwaysFade(!alwaysFade))}><span class="tick" aria-hidden="true">{#if alwaysFade}<MenuIcon name="check" size={14} />{/if}</span><span>Always fade when pausing</span></button>
  {:else}
    <button role="menuitem" disabled><span class="tick" aria-hidden="true"></span><span>This device can't fade sound</span></button>
  {/if}
  {#if pauseAfter !== null}
    <button role="menuitemcheckbox" class="menu-section" aria-checked={pauseAfter} onclick={() => choose(onPauseAfter)}><span class="tick" aria-hidden="true">{#if pauseAfter}<MenuIcon name="check" size={14} />{/if}</span><span>Pause after this track</span></button>
  {/if}
</ActionMenu>

<style>
  .tick { flex: 0 0 14px; }
</style>
