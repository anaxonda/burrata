<script lang="ts">
  import { getContext } from "svelte";
  import { CHAPTER_ORIGIN, type ChapterOpener, type ChapterOrigin } from "./lib/chapter-origin";

  let { origin, separator = false }: { origin: ChapterOrigin; separator?: boolean } = $props();
  const opener = getContext<ChapterOpener | undefined>(CHAPTER_ORIGIN);
</script>

{#if separator}<span aria-hidden="true"> · </span>{/if}
{#if opener?.enabled}
  <button type="button" class="chapter-link" title={origin.parent.title} aria-haspopup="dialog"
    onclick={event => { event.stopPropagation(); opener.open(origin); }}>from {origin.parent.title} ›</button>
{:else}
  <span class="chapter-link">from {origin.parent.title}</span>
{/if}

<style>
  .chapter-link { min-width:0; max-width:100%; flex:0 1 auto; padding:0; border:none; background:none; font:inherit; color:inherit; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  button.chapter-link { color:var(--accent); cursor:pointer; pointer-events:auto; position:relative; }
  button.chapter-link:hover { text-decoration:underline; }
  :global(.app-shell.phone) button.chapter-link { height:44px; min-width:44px; margin-block:calc(.5lh - 22px); }
</style>
