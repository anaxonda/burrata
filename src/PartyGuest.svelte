<script lang="ts">
  import { playable } from "./lib/api";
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
  let busy = $state(false);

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
      notice = errorText(failure, "Lost contact with the party.");
    }
  }

  $effect(() => {
    void refresh();
    const poll = setInterval(() => void refresh(), intervalMs);
    const tick = setInterval(() => (now = Date.now()), 1000);
    return () => { clearInterval(poll); clearInterval(tick); };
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
      const library = partyTool<{ items: PartyTrack[] }>("search_library", { query: text, limit: 20 }).then((r) => merge(r.items));
      const online = partyTool<{ items: PartyTrack[] }>("search_tracks", { query: text }).then((r) => merge(r.items)).catch(() => {});
      await library.catch((failure) => { notice = errorText(failure, "Search failed."); });
      await online;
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
      notice = `Added ${track.title ?? "track"}`;
    } catch (failure) {
      notice = errorText(failure, "Could not add that track.");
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
      notice = outcome.skipped ? "Skipped" : "Vote counted";
    } catch (failure) {
      notice = errorText(failure, "Could not vote.");
    } finally {
      busy = false;
      await refresh();
    }
  }
</script>

<main class="party-guest" data-testid="party-guest">
  <header>
    <h1>Party</h1>
    <span class="who" data-testid="party-who">{you?.name ?? name}</span>
  </header>

  {#if you}
    <p class="limits" data-testid="party-limits">
      <span data-testid="party-queued">{limitText(you)}</span>
      {#if waitLeft > 0}<span data-testid="party-wait"> · You can add again in {waitLeft} s</span>{/if}
    </p>
  {/if}

  <section class="now" aria-label="Now playing">
    {#if view?.nowPlaying}
      {@const item = view.nowPlaying}
      <div class="now-row">
        {#if item.track.artworkUrl}<img src={playable(item.track.artworkUrl)} alt="" width="56" height="56" />{/if}
        <div>
          <strong data-testid="party-now-title">{item.track.title}</strong>
          <div class="muted">{item.track.artist ?? ""}</div>
          {#if item.addedBy}<div class="muted">added by {item.addedBy}</div>{/if}
        </div>
      </div>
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

  <section aria-label="Search">
    <form onsubmit={(event) => { event.preventDefault(); void search(); }}>
      <input type="search" bind:value={query} placeholder="Search for a track" aria-label="Search for a track" data-testid="party-search" />
      <button type="submit" disabled={searching || !query.trim()}>Search</button>
    </form>
    {#if blocked}<p class="muted" data-testid="party-blocked">{blocked}</p>{/if}
    <ul class="results" data-testid="party-results">
      {#each results as track (track.id)}
        <li>
          <span class="line">{trackLine(track)}</span>
          <button type="button" disabled={busy || blocked !== null} onclick={() => void add(track)}>Add</button>
          {#if view?.settings?.allowPlayNext}
            <button type="button" disabled={busy || blocked !== null} onclick={() => void add(track, true)}>Play next</button>
          {/if}
        </li>
      {/each}
    </ul>
    {#if searched && !searching && !results.length}<p class="muted">No results.</p>{/if}
  </section>

  {#if notice}<p class="notice" role="status" data-testid="party-notice">{notice}</p>{/if}

  <section aria-label="Queue">
    <h2>Up next{#if view?.queueTotal} <small>({view.queueTotal})</small>{/if}</h2>
    <ul class="queue" data-testid="party-queue">
      {#each view?.queue ?? [] as item (item.entryId)}
        <li>
          <span class="line">{trackLine(item.track)}</span>
          {#if item.addedBy}<small data-testid="party-added-by">added by {item.addedBy}</small>{/if}
        </li>
      {:else}
        <li class="muted">The queue is empty.</li>
      {/each}
    </ul>
  </section>
</main>

<style>
  .party-guest { max-width: 32rem; margin: 0 auto; padding: 1rem; display: grid; gap: 1rem; color: var(--text, #eee); }
  header { display: flex; align-items: baseline; justify-content: space-between; }
  h1 { margin: 0; color: #e879f9; font-size: 1.3rem; }
  h2 { margin: 0 0 0.4rem; font-size: 1rem; }
  .muted { opacity: 0.65; font-size: 0.85rem; }
  .limits { margin: 0; font-size: 0.9rem; }
  .now-row { display: flex; gap: 0.75rem; align-items: center; }
  .now-row img { border-radius: 6px; object-fit: cover; }
  form { display: flex; gap: 0.5rem; }
  form input { flex: 1; font-size: 1rem; }
  ul { list-style: none; margin: 0.5rem 0 0; padding: 0; display: grid; gap: 0.3rem; }
  li { display: flex; align-items: center; gap: 0.4rem; }
  .line { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .queue small { opacity: 0.7; white-space: nowrap; }
  .skip { margin-top: 0.5rem; }
  .notice { margin: 0; color: #e879f9; }
  button { min-height: 2.4rem; }
</style>
