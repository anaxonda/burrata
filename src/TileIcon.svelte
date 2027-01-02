<script lang="ts">
  /** A tile mark drawn as an SVG: centred, the same on every system, and no text the bundled font lacks. */
  import MenuIcon from "./MenuIcon.svelte";
  import type { MenuIconName } from "./lib/menu-icon";
  let { glyph, size = "1.15em" }: { glyph: string; size?: string } = $props();
  const NAMES: Record<string, MenuIconName> = { "\u2665": "heart-fill", "\u25f7": "history", "\u25a4": "list", "\u266b": "music", "\u25c9": "radio" };
  const name = $derived(NAMES[glyph.replace("\ufe0e", "").trim()]);
</script>
{#if name}<span class="tile-icon" data-icon={name}><MenuIcon {name} {size} /></span>{:else}{glyph}{/if}
<style>.tile-icon { display: flex; flex: none; margin: auto; }</style>
