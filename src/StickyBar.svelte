<script lang="ts">
  /** The one sticky bar: opaque, bleeds across the scroller's padding, flush at the top. Styling: `.sticky-bar` in style.css. */
  import type { Snippet } from "svelte";
  let { class: className = "", inset, children, ...rest }: { class?: string; /** Inline bleed, a CSS length (default: the host's --sticky-inset). */ inset?: string; children: Snippet; [key: string]: unknown } = $props();
</script>

<div {...rest} class={`sticky-bar ${className}`} style:--sticky-inset={inset}>{@render children()}</div>
