<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups } from "./lib/track-actions";
  import { call } from "./lib/api";
  import type { MenuAnchorRect } from "./lib/menu-geometry";

  let { title, url, sourceLabel, onShowMergedArtist }: { title: string; url: string; sourceLabel: string; onShowMergedArtist?: () => void | Promise<void> } = $props();
  let anchor = $state<MenuAnchorRect | null>(null);
  // The artist action table: "Show merged artist" and "Open on source" (wording supplied by the caller).
  const groups = $derived(buildActionGroups("artist", {
    merged: onShowMergedArtist ? () => void onShowMergedArtist?.() : undefined,
    source: { label: sourceLabel, run: () => void call("open_external_url", { url }).catch(() => {}), className: "source-link" },
  }));
</script>

<button class="source-actions-trigger" type="button" aria-label={`More actions for ${title}`}
  title="More actions" aria-haspopup="dialog" onclick={(event) => {
    event.currentTarget.focus();
    anchor = event.currentTarget.getBoundingClientRect();
  }}><MenuIcon name="more" /></button>
{#if anchor}
  <ActionSheet label={`Actions for ${title}`} title={title} closeLabel="Close actions" anchorRect={anchor} {groups} onClose={() => anchor = null} />
{/if}

<style>
  button { display:grid; place-items:center; box-sizing:border-box; min-width:34px; min-height:34px; padding:0 .4rem; font-size:1.2rem; line-height:1; }
</style>
