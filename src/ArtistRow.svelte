<!-- One artist of a list: the shared row with a round picture (square in Rave), name and one line of facts. -->
<script lang="ts">
  import ArtworkImage from "./ArtworkImage.svelte";
  import ListRow from "./ListRow.svelte";
  import type { ArtworkLookup } from "./lib/visible-artwork";

  let { name, facts = "", factsEnd = "", meta = "", pictures = true, artworkLookup, onclick, onmenu }: {
    name: string; facts?: string; factsEnd?: string; meta?: string;
    /** Off: a compact row without a gap where the picture would be. */
    pictures?: boolean;
    artworkLookup?: ArtworkLookup;
    onclick: () => void;
    onmenu?: (anchor: { x: number; y: number }) => void;
  } = $props();
  const initial = $derived(Array.from(name.trim())[0]?.toLocaleUpperCase() ?? "?");
</script>

{#snippet picture()}<ArtworkImage {artworkLookup} placeholderText={initial} />{/snippet}

{#snippet end()}{#if factsEnd}<span class="artist-facts-end">· {factsEnd}</span>{/if}{/snippet}

<ListRow as="li" class={pictures ? "artist-row" : "artist-row compact"} round title={name} subtitle={facts} subtitleEnd={end} {meta} {onclick} {onmenu}
  menuLabel={`More actions for ${name}`} art={pictures ? picture : undefined} />

<style>
  .artist-facts-end { flex: none; }
  :global(.artist-row.compact .phone-row-art) { display: none; }
  :global(.artist-row.compact.phone-row) { min-height: 48px; }
</style>
