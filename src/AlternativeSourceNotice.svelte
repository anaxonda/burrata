<script lang="ts">
  import InfoPopover from "./InfoPopover.svelte";
  import { alternativeSourceNotice } from "./lib/alternative-source-notice";
  let { matching, requestedTitle, requestedArtist, onChooseSource }: { matching: unknown; requestedTitle?: string | null; requestedArtist?: string | null; /** Opens the source search; absent for a listener who may not choose. */ onChooseSource?: () => void } = $props();
  const notice = $derived(alternativeSourceNotice(matching, requestedTitle, requestedArtist));
</script>
{#if notice}<span class="alternative-source"><span>{notice.label}{notice.performer ? ` · ${notice.performer}` : ""}</span><InfoPopover label="About this alternative" placement="top">Requested: {notice.requested}. Playing: {notice.playing}. Your library details are unchanged.</InfoPopover>{#if onChooseSource && notice.label.startsWith("Playing another version")}<button type="button" onclick={onChooseSource}>Choose another source</button>{/if}</span>{/if}
<style>
  .alternative-source{display:inline-flex;flex-wrap:wrap;align-items:center;column-gap:.3rem;max-width:100%;color:var(--muted,#a3a8ae);font-size:.75rem}.alternative-source > span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .alternative-source button{background:none;border:0;padding:0;color:inherit;font:inherit;text-decoration:underline;white-space:nowrap;cursor:pointer}
</style>
