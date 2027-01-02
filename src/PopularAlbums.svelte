<script module lang="ts">
  import type { ArtistReleaseRef } from "./lib/artist-types";
  import type { ActionHandlers } from "./lib/track-actions";
  /** What the app does for an album row: the same paths as every other album. */
  export interface AlbumRows {
    open: (release: ArtistReleaseRef) => void;
    play: (release: ArtistReleaseRef) => Promise<void>;
    actions: (release: ArtistReleaseRef) => ActionHandlers;
  }
</script>

<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import ListRow from "./ListRow.svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups } from "./lib/track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import PageError from "./PageError.svelte";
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
  let menu = $state<{ release: ArtistReleaseRef; rect: MenuAnchorRect | null } | null>(null);
  // A party guest adds songs; playing and queueing a whole album is not theirs (as on the album cards).
  const menuGroups = $derived.by(() => {
    if (!menu) return [];
    const actions = rows.actions(menu.release);
    return buildActionGroups("album", webDevice.party ? { ...actions, play: undefined, shuffle: undefined, next: undefined, queue: undefined } : actions, { hideDisabled: true });
  });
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

{#if menu}<ActionSheet class="album-menu" label={`Album actions for ${menu.release.title}`} title={menu.release.title} closeLabel="Close album actions" anchorRect={menu.rect} groups={menuGroups} onClose={() => menu = null} />{/if}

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
        <ListRow as="li" kind="albums" class="dense" title={item.title} subtitle={playing === item.releaseGroupMbid ? "Loading tracks…" : item.artist}
          menuLabel={`More actions for ${item.title}`} onclick={() => rows.open(release)}
          onmenu={point => menu = { release, rect: point.rect ?? { left: point.x, top: point.y, right: point.x, bottom: point.y } }}
          onPlay={webDevice.party ? undefined : () => void play(release)} playLabel={`Play album ${item.title}`}>
          {#snippet leading()}<span class="rank">{item.rank}</span>{/snippet}
          {#snippet art()}<ArtworkImage urls={[musicBrainzCover(release.sourceUrl)]} />{/snippet}
          {#snippet subtitleEnd()}{#if about}<span class="about">· {about}</span>{/if}{/snippet}
        </ListRow>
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
  .rank { flex: none; margin-inline-end: 8px; width: 2.2rem; text-align: end; color: var(--muted); font-variant-numeric: tabular-nums; font-size: .85rem; }
  .about { flex: none; }
  .more { display: block; margin: .5rem auto; min-height: 44px; }
  :global(.app-shell.phone) .rank { width: 1.5rem; }
</style>
