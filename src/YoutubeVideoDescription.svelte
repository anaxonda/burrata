<script lang="ts">
  import { onDestroy } from "svelte";
  import { boundedDescription, type YoutubeDescriptionLookup } from "./lib/youtube-description";

  let { videoId, title, existing, lookup }: {
    videoId: string;
    title: string;
    existing?: string | null;
    lookup: YoutubeDescriptionLookup;
  } = $props();

  let descriptionStatus = $state<"closed" | "loading" | "available" | "missing" | "timeout" | "unavailable">("closed");
  let text = $state("");
  let release: (() => void) | undefined;

  function toggle(event: Event & { currentTarget: HTMLDetailsElement }) {
    release?.();
    release = undefined;
    text = "";
    if (!event.currentTarget.open) {
      descriptionStatus = "closed";
      return;
    }
    const supplied = boundedDescription(existing);
    if (supplied !== null) {
      text = supplied;
      descriptionStatus = "available";
      return;
    }
    descriptionStatus = "loading";
    release = lookup(videoId, reply => {
      text = reply.kind === "available" ? reply.text : "";
      descriptionStatus = reply.kind;
    });
  }

  onDestroy(() => release?.());
</script>

<details ontoggle={toggle}>
  <summary aria-label={`Video description for ${title}`}>Video description</summary>
  {#if descriptionStatus === "available"}
    <p>{text}</p>
  {:else if descriptionStatus !== "closed"}
    <p role="status">{descriptionStatus === "loading" ? "Loading description…" :
      descriptionStatus === "missing" ? "No description available." :
      descriptionStatus === "timeout" ? "Description timed out. Close and reopen to retry." : "Could not load the description."}</p>
  {/if}
</details>

<style>
  details { margin-block-start: 0.25rem; }
  summary { width: fit-content; cursor: pointer; }
  p { margin-block: 0.35rem; white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
