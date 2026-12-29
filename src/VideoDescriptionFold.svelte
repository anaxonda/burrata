<script module lang="ts">
  import { call } from "./lib/api";
  import { youtubeDescriptionLookup } from "./lib/youtube-description";
  /** Shared by every Track info panel, so a video's description is asked for once. */
  const lookup = youtubeDescriptionLookup((command, args) => call(command, args));
</script>

<script lang="ts">
  import "./information-section.css";
  import VideoDescriptionText from "./VideoDescriptionText.svelte";
  // Keyed by video in the parent: another song starts closed, and leaving cancels a running read.
  let { videoId, text }: { videoId: string; text: string | null } = $props();
  let expanded = $state(false), overflow = $state(false);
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

<section class="information-section compact video-description-info" aria-label="Video description">
  <h2>Video description</h2>
  {#if shown !== null}
    <VideoDescriptionText text={shown} clamped={!expanded} onOverflow={value => overflow = value} />
    {#if overflow || expanded}
      <button type="button" class="subtle" aria-expanded={expanded} onclick={() => expanded = !expanded}>{expanded ? "Show less" : "Show more"}</button>
    {/if}
  {:else if !open}
    <button type="button" class="subtle" onclick={() => open = true}>Show more</button>
  {:else if !reply}<p role="status">Loading the description…</p>
  {:else if reply.kind === "missing"}<p role="status">This video has no description.</p>
  {:else}<p role="status">The description could not be loaded. <button class="subtle" type="button" onclick={() => attempt++}>Try again</button></p>{/if}
</section>
