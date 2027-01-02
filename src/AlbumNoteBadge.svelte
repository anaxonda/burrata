<script lang="ts">
  import { onMount } from "svelte";
  import { NOTES_CHANGED_EVENT, albumNoteBadge, albumNoteSummary, type AlbumNoteSummary } from "./lib/notes";

  let { artist, album }: { artist: string; album: string } = $props();
  let summary = $state<AlbumNoteSummary>();
  let revision = $state(0);
  onMount(() => {
    const refresh = () => revision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void revision;
    let current = true;
    void albumNoteSummary(artist, album).then(result => { if (current) summary = result; });
    return () => { current = false; };
  });
  const label = $derived(albumNoteBadge(summary));
</script>

{#if label}<small class="album-note-badge" title="This album has notes">✎ {label}</small>{/if}

<style>
  .album-note-badge{display:block;color:var(--note);font-size:11px}
</style>
