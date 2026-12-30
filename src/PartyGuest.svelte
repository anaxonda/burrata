<script lang="ts">
  import { transport as currentTransport } from "./lib/transport";
  import type { HttpTransport } from "./lib/http-transport";
  import { watchWebBeats, type BeatReply } from "./lib/web-playback";
  import { trackWithStreamGrid } from "./lib/stream-grid";
  import PartySpeaker from "./PartySpeaker.svelte";
  import PartyControls from "./PartyControls.svelte";
  import ConfirmHost from "./ConfirmHost.svelte";
  import { tick } from "svelte";
  import { installBackStack, uninstallPageHistory } from "./lib/back-stack";
  import { pageScrollOn, pageScrollTo, pageTop } from "./lib/page-scroll";
  import TransportIcon from "./TransportIcon.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import "./guest-tokens.css";
  import { partyArtworkSources } from "./lib/catalog-artwork";
  import ArtworkImage from "./ArtworkImage.svelte";
  import NowPlayingView from "./NowPlayingView.svelte";
  import QueueRow from "./QueueRow.svelte";
  import SlimSeekLine from "./SlimSeekLine.svelte";
  import { lyricRuntime } from "./lib/lyric-candidates";
  import { pageCapabilities } from "./lib/page-capabilities";
  import { backgroundMovementKey, loadNpAppearance, parseBackgroundMovement, parseSpinMultiplier, parseSpinSpeed, spinMultiplierKey, spinRpm, spinSecondsWith, spinSpeedKey } from "./lib/np-appearance";
  import { createGuestArtistSuggestions } from "./lib/federated-artist-suggestions";
  import SearchPanel, { type SearchPage, type Source } from "./SearchPanel.svelte";
  import { miniProgressTransform } from "./lib/playbar-layout";
  import type { Track } from "./lib/types";
  import {
    GUEST_SEARCH_SOURCES, addBlockedReason, errorText, limitText, partyTool, skipText, trackLine, rememberParty, savePartyName,
    type PartyGuestState, type PartyTrack,
  } from "./lib/party";

  let { name = "", intervalMs = 3000 }: { name?: string; intervalMs?: number } = $props();

  // This page stands without App: Back closes an open sheet here too. It has no pages behind it, so otherwise Back leaves as usual.
  installBackStack({ canGoBack: () => false, goBack: () => {}, sheetsOnly: true });
  $effect(() => () => uninstallPageHistory());

  let view = $state<PartyGuestState | null>(null);
  let fetchedAt = $state(Date.now());
  let now = $state(Date.now());
  let notice = $state("");
  /** Confirmations ("Added ...") and errors fade after a few seconds; lost contact stays until the host answers. */
  const NOTICE_SECONDS = 4;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;
  /** A pending "Added" timer must not cut an error short. */
  function fail(text: string): void {
    if (text === lost) { clearTimeout(noticeTimer); notice = text; }
    else flash(text);
  }
  function flash(text: string): void {
    notice = text;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => (notice = ""), NOTICE_SECONDS * 1000);
  }
  let busy = $state(false);
  type GuestTab = "search" | "queue" | "now";
  let tab = $state<GuestTab>("search");
  let bottomHeight = $state(0);
  // In page-scroll mode the tabs share the document's one position: each keeps its own.
  const tabTops: Partial<Record<GuestTab, number>> = {};
  function showTab(next: GuestTab): void {
    // A message about one tab's action does not follow to another.
    if (next !== tab && notice !== lost) notice = "";
    if (!pageScrollOn()) { tab = next; return; }
    if (next === tab) { pageScrollTo(0); return; }
    tabTops[tab] = pageTop();
    tab = next;
    void tick().then(() => pageScrollTo(tabTops[next] ?? 0));
  }

  const you = $derived(view?.you);
  /** Seconds left of the add rate limit, counted down locally between polls. */
  const waitLeft = $derived(Math.max(0, (you?.nextAddInSeconds ?? 0) - Math.floor((now - fetchedAt) / 1000)));
  const blocked = $derived(addBlockedReason(you, waitLeft));
  const skip = $derived(view?.skip);
  /** Every button on this page comes from here: what the host does not grant is absent. */
  const can = $derived(pageCapabilities("party", null, view));

  /** The notice of a failed poll: gone again once the host answers. */
  let lost = "";
  async function refresh(): Promise<void> {
    try {
      view = await partyTool<PartyGuestState>("get_party_state");
      if (lost && notice === lost) notice = "";
      lost = "";
      fetchedAt = Date.now();
      now = fetchedAt;
      rememberParty(view?.partyName || view?.settings?.hostName || "Party", view?.history);
    } catch (failure) {
      lost = errorText(failure, "Lost contact with the party.");
      fail(lost);
    }
  }

  $effect(() => {
    void refresh();
    const poll = setInterval(() => void refresh(), intervalMs);
    const tick = setInterval(() => (now = Date.now()), 1000);
    return () => { clearInterval(poll); clearInterval(tick); clearTimeout(noticeTimer); };
  });

  /** The shared search runs one source at a time through the one read-only search tool the party tier allows. */
  async function searchSource(request: { query: string; sourceIds: string[]; kinds: string[]; cursor?: string | null; limit: number }): Promise<SearchPage> {
    const page = await partyTool<SearchPage>("search_source", {
      query: request.query, sourceIds: request.sourceIds, kinds: request.kinds, limit: request.limit,
      ...(request.cursor ? { cursor: request.cursor } : {}),
    });
    if (request.sourceIds[0] !== "library" || !page?.results) return page;
    // A library song carries no cover address; the server has the cover by track id.
    return { ...page, results: page.results.map((row) => row.track && !row.artworkUrl ? { ...row, artworkUrl: partyArtworkSources(row.track)[0] ?? null } : row) };
  }
  /** The host's library is a source only while the host shares it (the server enforces this too). */
  const sources = $derived<Source[]>([
    ...(can.library || can.hostPlaylists ? [{ id: "library", name: "My library" } satisfies Source] : []),
    ...GUEST_SEARCH_SOURCES.filter(source => can.sources.includes(source.id)),
  ]);

  const federatedArtistSuggestions = createGuestArtistSuggestions(partyTool, () => sources, () => "party");

  async function add(track: PartyTrack | Track, playNext = false): Promise<void> {
    busy = true;
    notice = "";
    try {
      await partyTool("party_add_to_queue", { trackId: track.id, ...(playNext ? { playNext: true } : {}) });
      flash(`Added ${track.title ?? "track"}`);
    } catch (failure) {
      fail(`${track.title ?? "Track"}: ${errorText(failure, "Could not add that track.")}`);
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

  const nowPaused = $derived(view?.status === "paused" || view?.nowPlaying?.paused === true);
  async function togglePause(): Promise<void> {
    if (busy || !can.pause) return;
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
    if (busy || can.skip === "off") return;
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

  const item = $derived(view?.nowPlaying ?? null);
  const art = $derived(item ? partyArtworkSources(item.track)[0] ?? null : null);
  /** The server's compact row as the Now Playing view's track: only the fields it was sent. */
  const track = $derived<Track | null>(item ? {
    ...item.track, title: item.track.title ?? "Unknown track", artist: item.track.artist ?? "",
    provider: (item.track.provider ?? "") as Track["provider"], providerId: "", artworkUrl: art ?? undefined,
  } as Track : null);
  const duration = $derived(item?.duration ?? item?.track.durationSeconds ?? 0);
  /** The host's position at the last poll, counted on while it plays. */
  const position = $derived(Math.min(duration || Infinity, (item?.position ?? 0) + (nowPaused ? 0 : Math.max(0, now - fetchedAt) / 1000)));

  // A party has a shared clock. Only ask for the visible song, without
  // starting playback or spending an AI request to find its source.
  const beatEntry = $derived(tab === "now" && can.beats && item ? item.entryId : null);
  const beatSong = $derived(beatEntry ? item?.track.id : null);
  let grid = $state.raw<BeatReply | null>(null);
  $effect(() => {
    grid = null;
    if (!beatEntry || !beatSong) return;
    const abort = new AbortController();
    let stop: (() => void) | undefined;
    void (currentTransport() as HttpTransport).signStream(beatSong, {probe:true, preload:true}, abort.signal)
      .then(({info}) => {
        if (info?.beatKey && !abort.signal.aborted)
          stop = watchWebBeats(info.beatKey, "light", reply => { grid = reply; }, request => partyTool<BeatReply>("get_stream_beats", request));
      }).catch(() => {});
    return () => { abort.abort(); stop?.(); };
  });
  const beatTrack = $derived(track && can.beats ? trackWithStreamGrid(track,grid,true).track : track);

  const readSetting = (key: string) => { try { return localStorage.getItem(key); } catch { return null; } };
  const look = loadNpAppearance({ getItem: readSetting });
  const spinSeconds = spinSecondsWith(spinRpm(parseSpinSpeed(readSetting(spinSpeedKey)), null), parseSpinMultiplier(readSetting(spinMultiplierKey)));
  const movement = parseBackgroundMovement(readSetting(backgroundMovementKey));
  const recordLabel = readSetting("burrata.np-record-label.v1") === "cover" ? "cover" as const : "none" as const;

  /** Double tap on the artwork does what the buttons may do: pause, and next with direct skip. Never seeks. */
  const artworkTransport = $derived(can.pause || can.skip === "direct" ? {
    togglePlay: () => void togglePause(),
    previous: () => {},
    next: () => { if (can.skip === "direct") void voteSkip(); },
    seek: () => {},
    position: () => position,
    duration: () => duration,
    canSeek: () => false,
    identity: () => item?.entryId ?? null,
  } : undefined);
</script>

{#snippet transport(compact: boolean)}
  {#if can.pause}
    <button type="button" class="control" class:compact disabled={busy} aria-label={nowPaused ? "Resume" : "Pause"} onclick={() => void togglePause()} data-testid={compact ? "party-mini-pause" : "party-pause"}>
      <TransportIcon name={nowPaused ? "play" : "pause"} />{#if !compact}<span>{nowPaused ? "Resume" : "Pause"}</span>{/if}
    </button>
  {/if}
  {#if can.skip !== "off"}
    {@const label = can.skip === "direct" ? "Skip" : you?.votedToSkip ? "You voted to skip" : "Vote to skip"}
    <button type="button" class="control" class:compact disabled={busy || (can.skip === "vote" && you?.votedToSkip)} aria-label={label} onclick={() => void voteSkip()} data-testid={compact ? "party-mini-skip" : "party-skip"}>
      <TransportIcon name="next" />{#if !compact}<span>{label}</span>{/if}
    </button>
  {/if}
{/snippet}

{#snippet nowControls()}
  {#if item?.addedBy}<p class="muted by">added by {item.addedBy}{#if nowPaused && item.pausedBy}{" · "}<span data-testid="party-paused-by">Paused by {item.pausedBy}</span>{/if}</p>
  {:else if nowPaused && item?.pausedBy}<p class="muted by" data-testid="party-paused-by">Paused by {item.pausedBy}</p>{/if}
  {#if duration > 0}
    <div class="progress" data-testid="party-progress">
      <span>{lyricRuntime(Math.floor(position))}</span>
      <SlimSeekLine playing={!nowPaused} positionSec={position} {duration} canSeek={false} coverUrl={art} />
      <span>{lyricRuntime(duration)}</span>
    </div>
  {/if}
  {#if can.pause || can.skip !== "off"}<div class="controls">{@render transport(false)}</div>{/if}
  {#if can.skip === "vote" && skip}<p class="muted votes" data-testid="party-votes">{skipText(skip)}</p>{/if}
{/snippet}

<!-- .phone shares the owner's compact phone search (phone-layout.css): one row, options in a sheet. -->
<main class="party-guest" class:phone={isPhone()} data-testid="party-guest" data-tab={tab} style:--party-bottom="{bottomHeight}px">
  <header>
    <h1 data-testid="party-guest-title" title={view?.settings?.hostName || undefined}>{view?.settings?.hostName || "Party"}</h1>
    {#if you && !renaming && view?.active !== false}<span class="limits" data-testid="party-queued">{limitText(you)}</span>{/if}
    {#if view?.speakerAvailable}<PartySpeaker />{/if}
    {#if view?.roles}<PartyControls summary={view.roles} onchange={refresh} />{/if}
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

  {#if view && view.active === false}
    <p class="ended" role="status" data-testid="party-ended">The party has ended.</p>
  {:else}
  <div class="panes">
    <section class="pane" aria-label="Search" hidden={tab !== "search"}>
      {#if view && !can.library}<p class="muted" data-testid="party-online-only">Searching online sources only.</p>{/if}
      {#if blocked}<p class="muted" data-testid="party-blocked">{blocked}</p>{/if}
      <div class="shared-search" data-testid="party-search-panel">
        <SearchPanel guest {federatedArtistSuggestions} availableSources={sources} {searchSource}
          onQueue={(track) => void guardedAdd(track)} onNext={can.playNext ? (track) => void guardedAdd(track, true) : undefined} />
      </div>
    </section>

    <section class="pane" aria-label="Queue" hidden={tab !== "queue"}>
      <h2>Up next{#if view?.queueTotal}{" "}<small data-testid="party-up-next-count">({view.queueTotal})</small>{/if}</h2>
      <ul class="queue" data-testid="party-queue">
        {#each view?.queue ?? [] as item (item.entryId)}
          <QueueRow track={item.track} addedBy={item.addedBy} own={item.own === true} />
        {:else}
          <li class="muted">The queue is empty.</li>
        {/each}
      </ul>
    </section>

    <section class="pane now" aria-label="Now playing" hidden={tab !== "now"}>
      {#if item && track}
        {#if tab === "now"}
          <NowPlayingView embedded details={false} bottom={0} {track} artworkTrack={track} title={track.title} artworkUrl={art}
            ambientBackground={look.background === "ambient"} artworkStyle={look.style} {recordLabel} {spinSeconds} backgroundMovement={movement} playing={!nowPaused}
            beat={{ track: beatTrack, pulse: can.beats && grid?.beatGrid ? "subtle" : "off", ring: "off", latencyMs: 0, live: null, liveAtMs: 0 }} playbackIdentity={item.entryId} absolutePosition={position}
            {artworkTransport} doubleTapSides="track" extra={nowControls} />
        {/if}
      {:else}
        <p class="muted empty">Nothing is playing yet. Add a track.</p>
      {/if}
    </section>
  </div>
  {/if}

  <div class="bottom" bind:clientHeight={bottomHeight}>
  {#if notice}<p class="notice" role="status" data-testid="party-notice">{notice}</p>{/if}

  {#if view?.active !== false}
  {#if item && tab !== "now"}
    <div class="mini" data-testid="party-mini" aria-label="Now playing">
      <span class="mini-progress" aria-hidden="true"><span style:transform={miniProgressTransform(position, duration)}></span></span>
      <button type="button" class="mini-open" onclick={() => showTab("now")}>
        <span class="mini-art">{#if art}<ArtworkImage urls={[art]} />{:else}<span aria-hidden="true">♫</span>{/if}</span>
        <span class="mini-copy"><strong class="line">{item.track.title}</strong><small class="line">{item.track.artist ?? ""}</small></span>
      </button>
      {@render transport(true)}
    </div>
  {/if}

  <nav class="tabs" aria-label="Party tabs">
    {#each [["search", "Search"], ["queue", "Queue"], ["now", "Now Playing"]] as [id, label] (id)}
      <button type="button" class:active={tab === id} aria-current={tab === id ? "page" : undefined} onclick={() => showTab(id as GuestTab)}>{label}</button>
    {/each}
  </nav>
  {/if}
  </div>
  <!-- Inside: the colours and buttons of this page are defined on .party-guest. -->
  <ConfirmHost />
</main>

<style>
  .party-guest { position: fixed; inset: 0; display: flex; flex-direction: column; box-sizing: border-box; max-width: 32rem; margin: 0 auto; color: var(--text); background: var(--base); }
  header { position: relative; z-index: 56; display: flex; flex-wrap: wrap; gap: 0 0.6rem; align-items: center; padding: calc(0.4rem + var(--sai-top)) 1rem 0.1rem; }
  h1 { flex: 1 1 6rem; min-width: 0; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--party); font-size: 1.15rem; }
  h2 { margin: 0 0 0.4rem; font-size: 1rem; }
  .muted { opacity: 0.65; font-size: 0.85rem; }
  .limits { font-size: 0.8rem; opacity: 0.75; white-space: nowrap; }
  .bottom { display: contents; }
  .panes { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .pane { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; padding: 0 1rem 1rem; }
  .pane[hidden] { display: none; }
  .pane.now:not([hidden]) { display: flex; flex-direction: column; padding: 0; }
  .empty, .ended { margin: auto; padding: 1rem; text-align: center; }
  .shared-search { min-height: 0; }
  /* The pane already has the side padding. */
  .party-guest.phone .shared-search :global(.search-content > .search-form) { padding-inline: 0; }
  .party-guest.phone .shared-search :global(.catalog-coverage) { margin-inline: 0; }
  ul { list-style: none; margin: 0.5rem 0 0; padding: 0; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.15rem; }
  /* Titles keep to one line. A guest cannot hover for the rest, so the line under it (artist, who added) still wraps. */
  .queue :global(.queue-row .line) { -webkit-mask-image: none; mask-image: none; }
  .queue :global(.queue-row strong.line) { display: block; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .queue :global(.queue-row small.line) { white-space: normal; overflow-wrap: anywhere; }
  .by, .votes { margin: 2px 0 0; }
  .progress { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; align-items: center; gap: 8px; margin-top: 4px; font-size: 0.75rem; font-variant-numeric: tabular-nums; }
  .progress :global(.slim) { cursor: default; }
  .progress :global(.knob) { display: none; }
  .controls { display: flex; flex-wrap: wrap; justify-content: center; gap: 0.5rem; margin-top: 4px; }
  .control { display: inline-flex; align-items: center; justify-content: center; gap: 0.4rem; min-height: 48px; min-width: 48px; padding: 0 1.1rem; }
  .control.compact { flex: none; padding: 0; }
  .notice { position: relative; z-index: 56; margin: 0; padding: 4px 1rem; text-align: center; font-size: 0.85rem; }
  .mini { position: relative; z-index: 56; display: flex; align-items: center; gap: 0.35rem; min-height: 56px; padding: 0 0.5rem; border-top: 1px solid var(--line); background: color-mix(in srgb, var(--base) 92%, var(--party) 8%); }
  .mini-progress { position: absolute; inset: 0 0 auto; height: 2px; }
  .mini-progress > span { display: block; height: 100%; background: var(--accent); transform-origin: left; }
  .mini-open { flex: 1; min-width: 0; display: flex; align-items: center; gap: 0.6rem; text-align: left; border: 0; background: transparent; color: inherit; min-height: 56px; padding: 0; }
  .mini-art { flex: none; width: 44px; height: 44px; border-radius: 6px; overflow: hidden; display: grid; place-items: center; background: color-mix(in srgb, currentColor 8%, transparent); }
  .mini-art :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .mini-copy { flex: 1; min-width: 0; display: grid; }
  .mini .line { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .tabs { position: relative; z-index: 56; display: grid; grid-template-columns: repeat(3, 1fr); border-top: 1px solid var(--line); padding-bottom: var(--sai-bottom); background: color-mix(in srgb, var(--base) 94%, var(--party) 6%); }
  .tabs button { min-height: 56px; border: 0; border-radius: 0; background: transparent; color: inherit; opacity: 0.7; font-weight: 600; }
  .tabs button.active { color: var(--party); opacity: 1; box-shadow: inset 0 2px 0 var(--party); }
  button { min-height: 2.4rem; }
  button.who { flex: 0 1 auto; min-width: 0; max-width: 30%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; background: transparent; border: 0; padding: 4px 6px; font: inherit; color: inherit; cursor: pointer; text-decoration: underline dotted; text-underline-offset: 3px; }
  .who-edit { display: flex; flex: 1 0 100%; gap: 6px; align-items: center; }
  .who-edit input { flex: 1; min-width: 0; }
  /* Landscape phones and short windows: more width, so Now Playing puts the artwork beside its controls. */
  @media (max-height: 500px) {
    .party-guest { max-width: 56rem; }
    header { padding-top: calc(0.15rem + var(--sai-top)); }
    button.who { min-height: 32px; }
    .tabs button, .mini, .mini-open { min-height: 44px; }
  }
</style>
