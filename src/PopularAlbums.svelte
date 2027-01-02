<script module lang="ts">
  import type { ArtistReleaseRef } from "./lib/artist-types";
  import type { ActionHandlers } from "./lib/track-actions";
  /** What the app does for an album row: the same paths as every other album. */
  export interface AlbumRows {
    open: (release: ArtistReleaseRef) => void;
    play: (release: ArtistReleaseRef) => Promise<void>;
    actions: (release: ArtistReleaseRef) => ActionHandlers;
    openArtist: (release: ArtistReleaseRef) => void;
  }
</script>

<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import CompactAlbumCard from "./CompactAlbumCard.svelte";
  import PageError from "./PageError.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import { autoPage } from "./lib/auto-page";
  import { musicBrainzCover } from "./lib/catalog-artwork";
  import { mergePopular, popularArgs, popularKey, popularRelease, POPULAR_ROWS, type PopularFilters, type PopularPage, type PopularState } from "./lib/popular-albums";

  let { call, state: popular, onState, rows }: {
    call: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    state: PopularState;
    onState: (state: PopularState) => void;
    rows: AlbumRows;
  } = $props();

  let loading = $state<"" | "list" | "more">("");
  let failed = $state<"" | "list" | "more">("");
  let cancelled = $state(false);
  let playing = $state("");
  // A phone row is cover, title and "year · artist" (the year is never cut off) with its menu (Play is in it): no second line of buttons.
  const phone = $derived(isPhone());
  let sequence = 0;
  const wanted = $derived(popularKey(popular.filters));
  const shown = $derived(popular.result);
  // The old list stays until the new one answers; a failed question hides it, so no list stands under other filters.
  const stale = $derived(Boolean(shown) && popularKey(shown!.filters) !== wanted);
  const items = $derived(failed === "list" ? [] : shown?.items ?? []);
  onDestroy(() => { sequence++; });

  $effect(() => {
    const key = wanted;
    untrack(() => {
      cancelled = false;
      if (popular.result && popularKey(popular.result.filters) === key) { sequence++; loading = ""; failed = ""; return; }
      void load(false);
    });
  });

  async function load(more: boolean) {
    const filters: PopularFilters = more ? popular.result!.filters : popular.filters;
    const offset = more ? popular.result!.nextOffset : 0;
    if (typeof offset !== "number") return;
    const request = ++sequence;
    loading = more ? "more" : "list";
    failed = "";
    cancelled = false;
    try {
      const page = await call<PopularPage>("get_period_popularity", popularArgs(filters, offset));
      if (request !== sequence) return;
      if (!Array.isArray(page?.items)) throw new Error("Popular list incomplete");
      const list = mergePopular(more ? popular.result!.items : [], page.items);
      onState({ ...popular, result: { ...page, filters, items: list, nextOffset: list.length >= POPULAR_ROWS ? null : page.nextOffset ?? null } });
    } catch {
      if (request === sequence) failed = more ? "more" : "list";
    } finally {
      if (request === sequence) loading = "";
    }
  }

  function cancel() {
    sequence++;
    loading = "";
    // The chosen filters go back to those of the list that stays.
    if (popular.result) onState({ ...popular, filters: popular.result.filters });
    else cancelled = true;
  }

  async function play(release: ArtistReleaseRef) {
    const id = release.release.id;
    playing = id;
    try { await rows.play(release); }
    finally { if (playing === id) playing = ""; }
  }
</script>

<div class="popular">
  {#if loading === "list"}
    <p class="looking" role="status">Looking up albums ... <button type="button" onclick={cancel}>Cancel</button></p>
  {:else if failed === "list"}
    <PageError message="The popular releases list could not be loaded." onRetry={() => void load(false)} />
  {:else if cancelled}
    <button type="button" onclick={() => void load(false)}>Show albums</button>
  {/if}
  {#if shown && !stale && !shown.items.length && !loading && !failed}<p role="status">No albums found for these filters.</p>{/if}
  {#if shown?.incomplete && !stale}<p class="note">Some recent favourites may still be missing.</p>{/if}
  {#if items.length}
    <ol aria-label="Popular albums">
      {#each items as item (item.releaseGroupMbid)}
        {@const release = popularRelease(item)}
        {@const about = [release.year, shown?.filters.type === "all" ? item.type : ""].filter(Boolean).join(" · ")}
        <li>
          <span class="rank">{item.rank}</span>
          <CompactAlbumCard layout="list" expanded={false} openArea="card" title={item.title} artist={phone ? [about, item.artist].filter(Boolean).join(" · ") : item.artist}
            artwork={[musicBrainzCover(release.sourceUrl)]} actions={rows.actions(release)} loading={playing === item.releaseGroupMbid}
            onPlay={() => void play(release)} onTitle={() => rows.open(release)}
            onArtist={item.artistMbid && !phone ? () => rows.openArtist(release) : undefined}>
            {#snippet metadata()}{#if !phone}<small class="album-card-meta">{about}</small>{/if}{/snippet}
          </CompactAlbumCard>
        </li>
      {/each}
    </ol>
    {#if failed === "more"}
      <PageError message="More albums could not be loaded." onRetry={() => void load(true)} />
    {:else if typeof shown?.nextOffset === "number" && !stale}
      <button type="button" class="more" disabled={Boolean(loading)} use:autoPage={{ key: shown.nextOffset, enabled: !loading, onMore: () => load(true) }} onclick={() => void load(true)}>{loading === "more" ? "Looking up albums ..." : "Show more albums"}</button>
    {/if}
  {/if}
</div>

<style>
  .popular { min-width: 0; }
  .looking { display: flex; flex-wrap: wrap; align-items: center; gap: .6rem; margin: .4rem 0; }
  .note { margin: .3rem 0; color: var(--muted); font-size: 12px; }
  ol { margin: .3rem 0; padding: 0; list-style: none; }
  li { display: grid; grid-template-columns: 2.2rem minmax(0, 1fr); align-items: center; gap: .3rem; margin-block: .25rem; }
  .rank { text-align: end; color: var(--muted); font-variant-numeric: tabular-nums; font-size: .85rem; }
  .more { display: block; margin: .5rem auto; min-height: 44px; }
  :global(.app-shell.phone) li { grid-template-columns: 1.5rem minmax(0, 1fr); margin-block: 0; }
  :global(.app-shell.phone) li :global(.compact-album-card) { padding: .35rem .2rem; border-width: 1px 0 0; border-radius: 0; background: transparent; }
  :global(.app-shell.phone) li :global(.album-head) { flex-wrap: nowrap; }
  :global(.app-shell.phone) li :global(.album-copy) { flex: 1 1 0; }
  :global(.app-shell.phone) li :global(.album-actions) { flex: none; width: auto; margin: 0; }
  :global(.app-shell.phone) li :global(.album-actions .primary) { display: none; }
</style>
