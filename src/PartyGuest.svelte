<script lang="ts">
  import { playable } from "./lib/api";
  import QueueRow from "./QueueRow.svelte";
  import SearchPanel, { type SearchPage, type Source } from "./SearchPanel.svelte";
  import type { Track } from "./lib/types";
  import {
    GUEST_SEARCH_SOURCES, addBlockedReason, errorText, limitText, partyTool, skipText, trackLine, rememberParty, savePartyName,
    type PartyGuestState, type PartyTrack,
  } from "./lib/party";

  let { name = "", intervalMs = 3000 }: { name?: string; intervalMs?: number } = $props();

  let view = $state<PartyGuestState | null>(null);
  let fetchedAt = $state(Date.now());
  let now = $state(Date.now());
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
      rememberParty(view?.partyName || view?.settings?.hostName || "Party", view?.history);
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

  /** The shared search runs one source at a time through the one read-only search tool the party tier allows. */
  function searchSource(request: { query: string; sourceIds: string[]; kinds: string[]; cursor?: string | null; limit: number }): Promise<SearchPage> {
    return partyTool<SearchPage>("search_source", {
      query: request.query, sourceIds: request.sourceIds, kinds: request.kinds, limit: request.limit,
      ...(request.cursor ? { cursor: request.cursor } : {}),
    });
  }
  /** The host's library is a source only while the host shares it (the server enforces this too). */
  const sources = $derived<Source[]>([
    ...(view?.settings?.shareLibrary === true ? [{ id: "library", name: "My library" } satisfies Source] : []),
    ...GUEST_SEARCH_SOURCES,
  ]);

  async function add(track: PartyTrack | Track, playNext = false): Promise<void> {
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

  /** The rate and queue limits are the server's; the page only says why an add is held back. */
  async function guardedAdd(track: Track, playNext = false): Promise<void> {
    if (busy) return;
    if (blocked) { fail(blocked); return; }
    await add(track, playNext);
  }

  const canPause = $derived(view?.settings?.pauseControl === "everyone");
  const nowPaused = $derived(view?.status === "paused" || view?.nowPlaying?.paused === true);
  async function togglePause(): Promise<void> {
    busy = true;
    notice = "";
    try {
      await partyTool("party_set_paused", { paused: !nowPaused });
      flash(nowPaused ? "Resumed" : "Paused");
    } catch (failure) {
      fail(errorText(failure, "Could not change playback."));
    } finally {
      busy = false;
      await refresh();
    }
  }

  let renaming = $state(false);
  let draftName = $state("");
  async function saveName(): Promise<void> {
    const wanted = draftName.trim();
    if (!wanted || wanted === (you?.name ?? name)) { renaming = false; return; }
    busy = true;
    try {
      const outcome = await partyTool<{ name: string }>("party_rename_self", { name: wanted });
      savePartyName(outcome?.name ?? wanted);
      renaming = false;
      flash("Name changed");
    } catch (failure) {
      fail(errorText(failure, "Could not change your name."));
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
    <h1 data-testid="party-guest-title">{view?.settings?.hostName || "Party"}</h1>
    {#if renaming}
      <form class="who-edit" data-testid="party-who-form" onsubmit={(event) => { event.preventDefault(); void saveName(); }}>
        <input aria-label="Your name" maxlength="24" bind:value={draftName} onkeydown={(event) => { if (event.key === "Escape") renaming = false; }} />
        <button type="submit" disabled={busy}>Save</button>
        <button type="button" onclick={() => (renaming = false)}>Cancel</button>
      </form>
    {:else}
      <button type="button" class="who" data-testid="party-who" aria-label="Your name: {you?.name ?? name}. Tap to change" onclick={() => { draftName = you?.name ?? name; renaming = true; }}>{you?.name ?? name}</button>
    {/if}
  </header>

  {#if you}
    <p class="limits" data-testid="party-limits">
      <span data-testid="party-queued">{limitText(you)}</span>
    </p>
  {/if}

  <div class="panes">
    <section class="pane" aria-label="Search" hidden={tab !== "search"}>
      {#if view && view.settings?.shareLibrary !== true}<p class="muted" data-testid="party-online-only">Searching online sources only.</p>{/if}
      {#if blocked}<p class="muted" data-testid="party-blocked">{blocked}</p>{/if}
      <div class="shared-search" data-testid="party-search-panel">
        <SearchPanel guest availableSources={sources} {searchSource}
          onQueue={(track) => void guardedAdd(track)} onNext={view?.settings?.allowPlayNext ? (track) => void guardedAdd(track, true) : undefined} />
      </div>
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
        {#if nowPaused && item.pausedBy}<div class="muted" data-testid="party-paused-by">Paused by {item.pausedBy}</div>{/if}
        {#if canPause}
          <button type="button" class="skip" disabled={busy} onclick={() => void togglePause()} data-testid="party-pause">{nowPaused ? "Resume" : "Pause"}</button>
        {/if}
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
  .party-guest { position: fixed; inset: 0; display: flex; flex-direction: column; box-sizing: border-box; max-width: 32rem; margin: 0 auto; color: var(--text); background: var(--base); }
  /* This page is not inside .app-shell, which defines the theme tokens the shared search panel and controls use. */
  .party-guest {
    --base: #101412; --surface: #191e1b; --raised: #202723; --line: #2c352f; --text: #e5ebe7; --muted: #94a399; --accent: #b8ec8c; --accent-ink: #10140f; --danger: #f08a78; --party: #e879f9;
    --button-radius: 8px; --button-fill: color-mix(in srgb, var(--raised) 88%, var(--text));
    color-scheme: dark;
  }
  header { display: flex; flex-wrap: wrap; gap: 0.25rem 0.75rem; align-items: baseline; justify-content: space-between; padding: calc(0.75rem + var(--sai-top)) 1rem 0.25rem; }
  h1 { min-width: 0; margin: 0; overflow-wrap: anywhere; color: var(--party); font-size: 1.3rem; }
  h2 { margin: 0 0 0.4rem; font-size: 1rem; }
  .muted { opacity: 0.65; font-size: 0.85rem; }
  .limits { margin: 0; padding: 0 1rem 0.4rem; font-size: 0.9rem; }
  .panes { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; padding: 0 1rem 1rem; }
  .pane[hidden] { display: none; }
  .shared-search { min-height: 0; }
  ul { list-style: none; margin: 0.5rem 0 0; padding: 0; display: grid; gap: 0.15rem; }
  .now { display: grid; gap: 0.35rem; justify-items: center; text-align: center; }
  .now-art { width: min(100%, 18rem); aspect-ratio: 1; border-radius: 12px; overflow: hidden; display: grid; place-items: center; background: color-mix(in srgb, currentColor 8%, transparent); font-size: 3rem; }
  .now-art img { width: 100%; height: 100%; object-fit: cover; }
  .skip { margin-top: 0.5rem; min-height: 48px; padding: 0 1.2rem; }
  .mini { display: flex; align-items: center; gap: 0.5rem; min-height: 56px; padding: 0 0.5rem 0 1rem; border-top: 1px solid var(--line); background: color-mix(in srgb, var(--base) 92%, var(--party) 8%); }
  .mini-open { flex: 1; min-width: 0; display: grid; text-align: left; border: 0; background: transparent; color: inherit; min-height: 56px; }
  .mini .line { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .mini-skip { min-width: 48px; min-height: 48px; }
  .tabs { display: grid; grid-template-columns: repeat(3, 1fr); border-top: 1px solid var(--line); padding-bottom: var(--sai-bottom); background: color-mix(in srgb, var(--base) 94%, var(--party) 6%); }
  .tabs button { min-height: 56px; border: 0; border-radius: 0; background: transparent; color: inherit; opacity: 0.7; font-weight: 600; }
  .tabs button.active { color: var(--party); opacity: 1; box-shadow: inset 0 2px 0 var(--party); }
  button { min-height: 2.4rem; }
  @media (prefers-color-scheme: light) {
    .party-guest { --base: #f6f8f4; --surface: #fff; --raised: #eaf0e6; --line: #d9e0d5; --text: #233229; --muted: #617265; --accent: #42792e; --accent-ink: #ffffff; --danger: #a62c29; --party: #a21caf; color-scheme: light; }
    /* The margins beside the column on a wide window. */
    :global(body:has(.party-guest)) { background: #f6f8f4; }
  }
  button.who { background: transparent; border: 0; padding: 4px 6px; font: inherit; color: inherit; cursor: pointer; text-decoration: underline dotted; text-underline-offset: 3px; }
  .who-edit { display: flex; flex: 1 0 100%; gap: 6px; align-items: center; }
  .who-edit input { flex: 1; min-width: 0; }
</style>
