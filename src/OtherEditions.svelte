<script lang="ts">
  import { untrack } from "svelte";
  import type { ArtistReleasePage, ArtistReleaseRef } from "./lib/artist-types";
  import { editionArtist, editionLabel, otherEditions, releaseGroupRef } from "./lib/other-editions";

  /** A compact "Other editions (N)" control for an album. Editions are read only when the user asks (one MusicBrainz request per page). */
  let { release, getReleaseEditions, onOpen }: {
    release: ArtistReleaseRef;
    getReleaseEditions?: (group: ArtistReleaseRef, artist: NonNullable<ReturnType<typeof editionArtist>>, cursor?: string | null) => Promise<ArtistReleasePage>;
    onOpen: (edition: ArtistReleaseRef) => void;
  } = $props();
  const group = $derived(releaseGroupRef(release));
  const artist = $derived(editionArtist(release));
  const available = $derived(Boolean(getReleaseEditions && group && artist));
  let editions = $state<ArtistReleaseRef[] | null>(null);
  let loading = $state(false), failed = $state(false), open = $state(false);
  let loadedFor = untrack(() => release.release.id);
  $effect(() => { const key = release.release.id; if (key !== loadedFor) { loadedFor = key; editions = null; failed = false; open = false; } });
  async function toggle() {
    open = !open;
    if (!open || editions || loading || !group || !artist || !getReleaseEditions) return;
    loading = true; failed = false;
    try {
      const rows: ArtistReleaseRef[] = [];
      let cursor: string | null | undefined;
      for (let page = 0; page < 4; page++) {
        const result = await getReleaseEditions(group, artist, cursor);
        rows.push(...result.items);
        cursor = result.nextCursor;
        if (!cursor) break;
      }
      editions = otherEditions(release, rows);
    } catch { failed = true; } finally { loading = false; }
  }
</script>

{#if available}
  <div class="other-editions">
    <button type="button" class="other-editions-toggle entity-link" aria-expanded={open} onclick={() => void toggle()}>{editions ? `Other editions (${editions.length})` : "Other editions"}</button>
    {#if open}
      {#if loading}<p class="muted" role="status">Loading editions…</p>
      {:else if failed}<p class="muted" role="alert">Could not load editions.</p>
      {:else if editions && !editions.length}<p class="muted" role="status">No other editions found.</p>
      {:else if editions}
        <ul aria-label="Other editions">
          {#each editions as edition (edition.release.id)}<li><button type="button" class="entity-link" onclick={() => onOpen(edition)}>{editionLabel(edition)}</button></li>{/each}
        </ul>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .other-editions { display: flex; flex-direction: column; align-items: flex-start; gap: .25rem; min-width: 0; font-size: .85rem; }
  .other-editions p { margin: 0; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: .2rem; max-width: 100%; }
  li button { text-align: start; overflow-wrap: anywhere; }
</style>
