<script lang="ts">
  /** The one sticky bar: opaque, bleeds across the scroller's padding, flush at the top. Styling: `.sticky-bar` in style.css. */
  import type { Snippet } from "svelte";
  import { heroRow as heroRowAction } from "./lib/hero-row";
  let { class: className = "", inset, heroRow = false, children, ...rest }: { class?: string; /** Inline bleed, a CSS length (default: the host's --sticky-inset). */ inset?: string; /** Phone hero page: this row takes over Back while pinned. */ heroRow?: boolean; children: Snippet; [key: string]: unknown } = $props();
</script>

<div {...rest} use:heroRowAction={heroRow} class={`sticky-bar ${className}`} style:--sticky-inset={inset}>{@render children()}</div>
