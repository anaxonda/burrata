<script lang="ts">
  import { playable } from "./lib/api";
  import QueueRow from "./QueueRow.svelte";
  import {
    addBlockedReason, errorText, limitText, partyTool, skipText, trackLine,
    type PartyGuestState, type PartyTrack,
  } from "./lib/party";

  let { name = "", intervalMs = 3000 }: { name?: string; intervalMs?: number } = $props();

  let view = $state<PartyGuestState | null>(null);
  let fetchedAt = $state(Date.now());
  let now = $state(Date.now());
  let query = $state("");
  let results = $state<PartyTrack[]>([]);
  let searching = $state(false);
  let searched = $state(false);
  let notice = $state("");
  /** Confirmations ("Added ...") fade after a few seconds; errors stay until the next action. */
  const NOTICE_SECONDS = 4;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;
  /** An error stays until the next action: a pending "Added" timer must not wipe it. */
  function fail(text: string): void {
    clearTimeout(noticeTimer);
    notice = text;
  }
  function flash(text: string): void {
    notice = text;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => (notice = ""), NOTICE_SECONDS * 1000);
  }
  let busy = $state(false);
  type GuestTab = "search" | "queue" | "now";
  let tab = $state<GuestTab>("search");

  const you = $derived(view?.you);
  /** Seconds left of the add rate limit, counted down locally between polls. */
  const waitLeft = $derived(Math.max(0, (you?.nextAddInSeconds ?? 0) - Math.floor((now - fetchedAt) / 1000)));
  const blocked = $derived(addBlockedReason(you, waitLeft));
  const skip = $derived(view?.skip);

  async function refresh(): Promise<void> {
    try {
      view = await partyTool<PartyGuestState>("get_party_state");
      fetchedAt = Date.now();
      now = fetchedAt;
    } catch (failure) {
      fail(errorText(failure, "Lost contact with the party."));
    }
  }

  $effect(() => {
    void refresh();
    const poll = setInterval(() => void refresh(), intervalMs);
    const tick = setInterval(() => (now = Date.now()), 1000);
    return () => { clearInterval(poll); clearInterval(tick); clearTimeout(noticeTimer); };
  });

  async function search(): Promise<void> {
    const text = query.trim();
    if (!text) return;
    searching = true;
    notice = "";
    results = [];
    try {
      // The host's library answers at once; online sources add to the list as they come.
      const seen = new Set<string>();
      const merge = (items: PartyTrack[] | undefined) => {
        for (const item of items ?? []) if (!seen.has(item.id)) { seen.add(item.id); results = [...results, item]; }
      };
      // The host's library is searched only when the host shares it; otherwise guests search online only.
      const online = partyTool<{ items: PartyTrack[] }>("search_tracks", { query: text }).then((r) => merge(r.items));
      const shared = view?.settings?.shareLibrary !== false;
      const library = shared
        ? partyTool<{ items: PartyTrack[] }>("search_library", { query: text, limit: 20 }).then((r) => merge(r.items))
        : Promise.resolve();
      await library.catch((failure) => { fail(errorText(failure, "Search failed.")); });
      await online.catch((failure) => { if (!shared) fail(errorText(failure, "Search failed.")); });
      searched = true;
    } finally {
      searching = false;
    }
  }

  async function add(track: PartyTrack, playNext = false): Promise<void> {
    busy = true;
    notice = "";
    try {
      await partyTool("party_add_to_queue", { trackId: track.id, ...(playNext ? { playNext: true } : {}) });
      flash(`Added ${track.title ?? "track"}`);
    } catch (failure) {
      fail(errorText(failure, "Could not add that track."));
    } finally {
      busy = false;
      await refresh();
    }
  }

  async function voteSkip(): Promise<void> {
    busy = true;
    notice = "";
    try {
      const outcome = await partyTool<{ skipped: boolean }>("party_vote_skip");
      flash(outcome.skipped ? "Skipped" : "Vote counted");
    } catch (failure) {
      fail(errorText(failure, "Could not vote."));
    } finally {
      busy = false;
      await refresh();
    }
  }
</script>

<main class="party-guest" data-testid="party-guest" data-tab={tab}>
  <header>
    <h1>Party</h1>
    <span class="who" data-testid="party-who">{you?.name ?? name}</span>
  </header>

  {#if you}
    <p class="limits" data-testid="party-limits">
      <span data-testid="party-queued">{limitText(you)}</span>
    </p>
  {/if}

  <div class="panes">
    <section class="pane" aria-label="Search" hidden={tab !== "search"}>
      <form onsubmit={(event) => { event.preventDefault(); void search(); (document.activeElement as HTMLElement | null)?.blur?.(); }}>
        <input type="search" enterkeyhint="search" autocomplete="off" bind:value={query} placeholder="Search for a track" aria-label="Search for a track" data-testid="party-search" />
        <button type="submit" disabled={searching || !query.trim()}>Search</button>
      </form>
      {#if view && view.settings?.shareLibrary === false}<p class="muted" data-testid="party-online-only">Searching online sources only.</p>{/if}
      {#if blocked}<p class="muted" data-testid="party-blocked">{blocked}</p>{/if}
      <ul class="results" data-testid="party-results">
        {#each results as track (track.id)}
          <QueueRow {track}>
            {#snippet actions()}
              <button type="button" disabled={busy || blocked !== null} onclick={() => void add(track)}>Add</button>
              {#if view?.settings?.allowPlayNext}
                <button type="button" disabled={busy || blocked !== null} onclick={() => void add(track, true)}>Play next</button>
              {/if}
            {/snippet}
          </QueueRow>
        {/each}
      </ul>
      {#if searched && !searching && !results.length}<p class="muted">No results.</p>{/if}
    </section>

    <section class="pane" aria-label="Queue" hidden={tab !== "queue"}>
      <h2>Up next{#if view?.queueTotal} <small data-testid="party-up-next-count">({view.queueTotal})</small>{/if}</h2>
      <ul class="queue" data-testid="party-queue">
        {#each view?.queue ?? [] as item (item.entryId)}
          <QueueRow track={item.track} addedBy={item.addedBy} own={Boolean(you?.name) && item.addedBy === you?.name} />
        {:else}
          <li class="muted">The queue is empty.</li>
        {/each}
      </ul>
    </section>

    <section class="pane now" aria-label="Now playing" hidden={tab !== "now"}>
      {#if view?.nowPlaying}
        {@const item = view.nowPlaying}
        <div class="now-art">{#if item.track.artworkUrl}<img src={playable(item.track.artworkUrl)} alt="" />{:else}<span aria-hidden="true">♫</span>{/if}</div>
        <strong data-testid="party-now-title">{item.track.title}</strong>
        <div class="muted">{item.track.artist ?? ""}</div>
        {#if item.addedBy}<div class="muted">added by {item.addedBy}</div>{/if}
        {#if skip && skip.mode !== "off"}
          <button type="button" class="skip" disabled={busy || (skip.mode === "vote" && you?.votedToSkip)} onclick={() => void voteSkip()} data-testid="party-skip">
            {skip.mode === "direct" ? "Skip" : you?.votedToSkip ? "You voted to skip" : "Vote to skip"}
          </button>
          {#if skip.mode === "vote"}<p class="muted" data-testid="party-votes">{skipText(skip)}</p>{/if}
        {/if}
      {:else}
        <p class="muted">Nothing is playing yet. Add a track.</p>
      {/if}
    </section>
  </div>

  {#if notice}<p class="notice" role="status" data-testid="party-notice">{notice}</p>{/if}

  {#if view?.nowPlaying && tab !== "now"}
    {@const playing = view.nowPlaying}
    <div class="mini" aria-label="Now playing">
      <button type="button" class="mini-open" onclick={() => (tab = "now")}>
        <strong class="line">{playing.track.title}</strong><small class="line">{playing.track.artist ?? ""}</small>
      </button>
      {#if skip && skip.mode !== "off"}
        <button type="button" class="mini-skip" aria-label={skip.mode === "direct" ? "Skip" : "Vote to skip"} disabled={busy || (skip.mode === "vote" && you?.votedToSkip)} onclick={() => void voteSkip()}>⏭</button>
      {/if}
    </div>
  {/if}

  <nav class="tabs" aria-label="Party tabs">
    {#each [["search", "Search"], ["queue", "Queue"], ["now", "Now Playing"]] as [id, label] (id)}
      <button type="button" class:active={tab === id} aria-current={tab === id ? "page" : undefined} onclick={() => (tab = id as GuestTab)}>{label}</button>
    {/each}
  </nav>
</main>

<style>
  .party-guest { position: fixed; inset: 0; display: flex; flex-direction: column; box-sizing: border-box; max-width: 32rem; margin: 0 auto; color: var(--text, #eee); background: var(--bg, #101412); }
  header { display: flex; align-items: baseline; justify-content: space-between; padding: calc(0.75rem + env(safe-area-inset-top, 0px)) 1rem 0.25rem; }
  h1 { margin: 0; color: #e879f9; font-size: 1.3rem; }
  h2 { margin: 0 0 0.4rem; font-size: 1rem; }
  .muted { opacity: 0.65; font-size: 0.85rem; }
  .limits { margin: 0; padding: 0 1rem 0.4rem; font-size: 0.9rem; }
  .panes { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; padding: 0 1rem 1rem; }
  .pane[hidden] { display: none; }
  form { display: flex; gap: 0.5rem; position: sticky; top: 0; padding: 0.25rem 0; background: var(--bg, #101412); z-index: 1; }
  form input { flex: 1; min-height: 48px; font-size: 16px; }
  ul { list-style: none; margin: 0.5rem 0 0; padding: 0; display: grid; gap: 0.15rem; }
  .now { display: grid; gap: 0.35rem; justify-items: center; text-align: center; }
  .now-art { width: min(100%, 18rem); aspect-ratio: 1; border-radius: 12px; overflow: hidden; display: grid; place-items: center; background: rgba(255,255,255,.08); font-size: 3rem; }
  .now-art img { width: 100%; height: 100%; object-fit: cover; }
  .skip { margin-top: 0.5rem; min-height: 48px; padding: 0 1.2rem; }
  .notice { margin: 0; padding: 0.4rem 1rem; color: #e879f9; }
  .mini { display: flex; align-items: center; gap: 0.5rem; min-height: 56px; padding: 0 0.5rem 0 1rem; border-top: 1px solid rgba(255,255,255,.12); background: color-mix(in srgb, var(--bg, #101412) 92%, #e879f9 8%); }
  .mini-open { flex: 1; min-width: 0; display: grid; text-align: left; border: 0; background: transparent; color: inherit; min-height: 56px; }
  .mini .line { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .mini-skip { min-width: 48px; min-height: 48px; }
  .tabs { display: grid; grid-template-columns: repeat(3, 1fr); border-top: 1px solid rgba(255,255,255,.12); padding-bottom: env(safe-area-inset-bottom, 0px); background: color-mix(in srgb, var(--bg, #101412) 94%, #e879f9 6%); }
  .tabs button { min-height: 56px; border: 0; border-radius: 0; background: transparent; color: inherit; opacity: 0.7; font-weight: 600; }
  .tabs button.active { color: #e879f9; opacity: 1; box-shadow: inset 0 2px 0 #e879f9; }
  button { min-height: 2.4rem; }
  @media (prefers-color-scheme: light) {
    .party-guest { --text: #1a1d1b; --bg: #f6f6f3; }
    .tabs, .mini { border-top-color: rgba(0,0,0,.14); }
  }
</style>
