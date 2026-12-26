<script module lang="ts">
  import { call } from "./lib/api";
  import { youtubeDescriptionLookup } from "./lib/youtube-description";
  /** Shared by every Track info panel, so a video's description is asked for once. */
  const lookup = youtubeDescriptionLookup((command, args) => call(command, args));
</script>

<script lang="ts">
  import VideoDescriptionText from "./VideoDescriptionText.svelte";
  // Keyed by video in the parent: another song starts closed, and leaving cancels a running read.
  let { videoId, text }: { videoId: string; text: string | null } = $props();
  let open = $state(false);
  let attempt = $state(0);
  let reply = $state<{ kind: string; text?: string } | null>(null);
  const shown = $derived(text ?? (reply?.kind === "available" ? reply.text ?? null : null));

  $effect(() => {
    attempt;
    if (!open || text !== null) return;
    reply = null;
    return lookup(videoId, (answer) => { reply = answer; });
  });
</script>

<details class="video-description-info" bind:open>
  <summary>Video description</summary>
  {#if shown !== null}<VideoDescriptionText text={shown} />
  {:else if !reply}<p class="note" role="status">Loading the description…</p>
  {:else if reply.kind === "missing"}<p class="note" role="status">This video has no description.</p>
  {:else}<p class="note" role="status">The description could not be loaded. <button type="button" onclick={() => attempt++}>Try again</button></p>{/if}
</details>

<style>
  .note { margin: 0; color: var(--muted); }
</style>
