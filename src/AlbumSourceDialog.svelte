<script lang="ts">
  import Dialog from "./Dialog.svelte";
  import { albumPlaylistReference, findAlbumSources, getLinkedAlbumPlaylist, linkAlbumPlaylist, reviewAlbumPlaylist, setAlbumSource, unlinkAlbumPlaylist, type AlbumLink, type AlbumLinkReview, type AlbumSourceRequest, type AlbumSourceRow, type AlbumSources } from "./lib/album-source";
  import { capabilities } from "./lib/api";
  import { cleanErrorText } from "./lib/not-shared";
  import { webDevice } from "./lib/web-device.svelte";

  /** What an album's songs without a source of their own play from. */
  let { request, call, onClose, onChosen = () => {} }: {
    request: AlbumSourceRequest;
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    onClose: () => void; /** Chosen for a song that just failed: it can play now. */ onChosen?: (trackId: string) => void;
  } = $props();
  let found = $state.raw<AlbumSources | null>(null), used = $state<string | null>(null), chosen = $state<string | null>(null);
  let busy = $state(false), error = $state("");
  const text = (reason: unknown) => cleanErrorText(reason instanceof Error ? reason.message : String(reason));
  const mayLink = $derived(!capabilities().guest && !webDevice.active?.guest && !webDevice.party
    && webDevice.me?.kind !== "guest" && webDevice.me?.kind !== "party");
  const spotifyScoped = $derived(request.spotifyAlbumId !== undefined);
  const updateRequired = "Update Burrata on the host to link a playlist to this Spotify edition.";
  let linkStatusError = $state<{ message: string; retry: boolean } | null>(null);
  let linkStatusAttempt = $state(0);
  let linked = $state.raw<AlbumLink | null>(null), linkSupported = $state(false);
  let playlist = $state(""), review = $state.raw<AlbumLinkReview | null>(null);
  let linkPending = $state<"preview" | "link" | "unlink" | null>(null);
  let linkError = $state(""), linkMessage = $state("");
  const mutating = $derived(busy || linkPending === "link" || linkPending === "unlink");
  let requestEpoch = 0, reviewEpoch = 0;
  const playlistInputId = $props.id();

  $effect(() => {
    const { trackId, spotifyAlbumId } = request;
    void linkStatusAttempt;
    const epoch = ++requestEpoch;
    found = null; error = ""; busy = false; used = null; chosen = null;
    linked = null; linkSupported = false; linkStatusError = null; playlist = "";
    resetReview(); linkPending = null;
    if (!mayLink) return;
    const readLink = (answer: { linked?: AlbumLink | null }) => {
      if (epoch !== requestEpoch || linkSupported) return;
      if (answer && Object.prototype.hasOwnProperty.call(answer, "linked")) {
        linked = answer.linked ?? null;
        linkSupported = true;
      } else if (spotifyAlbumId !== undefined) {
        linkStatusError = { message: updateRequired, retry: false };
      }
    };
    if (spotifyAlbumId === undefined) {
      findAlbumSources(call, trackId)
        .then(answer => {
          if (epoch === requestEpoch) {
            found = answer; chosen = answer.chosen ?? null; used = chosen ?? answer.used ?? null;
            readLink(answer);
          }
        })
        .catch(reason => { if (epoch === requestEpoch) error = text(reason); });
    }
    // Checking the link neither searches YouTube nor resolves the automatic album source.
    void getLinkedAlbumPlaylist(call, trackId, spotifyAlbumId).then(readLink).catch(reason => {
      if (epoch !== requestEpoch || spotifyAlbumId === undefined) return;
      const code = (reason as { code?: string } | null)?.code;
      const oldHost = code === "UNKNOWN_TOOL" || code === "UNSUPPORTED_ON_WEB"
        || /unknown album source field|(?:unknown|unexpected|unrecognized).*spotifyAlbumId/i.test(text(reason));
      linkStatusError = oldHost
        ? { message: updateRequired, retry: false }
        : { message: "Could not check the playlist link for this Spotify edition. Reopen the album or try again.", retry: true };
    });
    return () => { requestEpoch++; };
  });

  async function decide(source: AlbumSourceRow, decision: "choose" | "clear") {
    if (!mayLink || spotifyScoped || mutating) return;
    const epoch = requestEpoch, { trackId } = request;
    busy = true; error = "";
    try {
      await setAlbumSource(call, trackId, source.id, decision);
      if (epoch !== requestEpoch) return;
      used = chosen = decision === "choose" ? source.id : null;
      if (used && request.failed) { onChosen(trackId); close(); }
    } catch (reason) { if (epoch === requestEpoch) error = text(reason); }
    finally { if (epoch === requestEpoch) busy = false; }
  }

  function resetReview() {
    reviewEpoch++;
    review = null; linkError = ""; linkMessage = "";
  }

  function close() {
    requestEpoch++;
    resetReview();
    onClose();
  }

  function editPlaylist() {
    resetReview();
    if (linkPending === "preview") linkPending = null;
  }

  async function previewPlaylist() {
    if (!mayLink || !linkSupported || mutating || linkPending === "preview") return;
    resetReview();
    const ref = albumPlaylistReference(playlist);
    if (!ref) { linkError = "Enter a YouTube playlist URL or playlist ID."; return; }
    const epoch = requestEpoch, preview = reviewEpoch;
    const isCurrent = () => epoch === requestEpoch && preview === reviewEpoch;
    linkPending = "preview";
    try {
      const answer = await reviewAlbumPlaylist(call, request.trackId, ref, request.spotifyAlbumId);
      if (isCurrent()) { review = answer.review; linked = answer.linked; }
    } catch (reason) { if (isCurrent()) linkError = text(reason); }
    finally { if (isCurrent()) linkPending = null; }
  }

  async function savePlaylist() {
    const approved = review;
    if (!mayLink || mutating || !approved?.reviewId || approved.eligibleCount < 1) return;
    const epoch = requestEpoch;
    linkPending = "link"; resetReview();
    try {
      const answer = await linkAlbumPlaylist(call, request.trackId, approved.id, approved.reviewId, request.spotifyAlbumId);
      if (epoch === requestEpoch) {
        linked = answer.linked;
        playlist = "";
        linkMessage = "Playlist linked for missing audio.";
      }
    } catch (reason) {
      if (epoch === requestEpoch) linkError = `${text(reason)} Review the playlist again before saving.`;
    } finally { if (epoch === requestEpoch) linkPending = null; }
  }

  async function unlinkPlaylist() {
    if (!mayLink || mutating || !linked) return;
    const epoch = requestEpoch, { id } = linked;
    linkPending = "unlink"; resetReview();
    try {
      const answer = await unlinkAlbumPlaylist(call, request.trackId, id, request.spotifyAlbumId);
      if (epoch === requestEpoch) {
        linked = answer.linked;
        linkMessage = "Playlist unlinked from this edition.";
      }
    } catch (reason) { if (epoch === requestEpoch) linkError = text(reason); }
    finally { if (epoch === requestEpoch) linkPending = null; }
  }
  const detail = (source: AlbumSourceRow) => [
    source.kind === "playlist" ? `YouTube playlist · ${source.matched} of ${found!.songs} songs${source.sure ? "" : " · please check"}` : "Full album video",
    source.owner, request.failed && source.kind === "playlist" && source.songVideo ? `this song: ${source.songVideo}` : "",
  ].filter(Boolean).join(" · ");
</script>

<Dialog title="Choose a source" subtitle={found?.title ? `Album: ${found.title}` : ""} class="album-source-dialog" onClose={close} outside>
  {#if mayLink && spotifyScoped && !linkSupported}
    {#if linkStatusError}
      <p class="state error" role="alert">{linkStatusError.message}</p>
      {#if linkStatusError.retry}<button type="button" onclick={() => linkStatusAttempt++}>Retry</button>{/if}
    {:else}<p class="state" role="status">Checking the playlist link…</p>{/if}
  {:else if mayLink && !spotifyScoped && !found && !error}<p class="state" role="status">Looking on YouTube…</p>
  {:else if mayLink && !spotifyScoped && found && !found.sources.length}<p class="state" role="status">No playlist or video of this album was found.</p>
  {:else if mayLink && !spotifyScoped && found}<ul class="sources">
    {#each found.sources as source (source.id)}
      <li>
        <div class="about"><strong>{source.title}</strong><small>{detail(source)}</small></div>
        <div class="actions">
          {#if used === source.id}<span class="in-use">In use</span>{#if chosen === source.id}<button type="button" disabled={mutating} onclick={() => void decide(source, "clear")}>Undo</button>{/if}
          {:else}<button type="button" disabled={mutating} aria-label={`Use ${source.title}`} onclick={() => void decide(source, "choose")}>Use</button>{/if}
        </div>
      </li>
    {/each}
  </ul>{/if}
  {#if error}<p class="state error" role="alert">{error}</p>{/if}
  {#if mayLink && linkSupported}
    <section class="linked-playlist" class:edition-playlist={spotifyScoped} aria-label="Link a YouTube playlist">
      <form onsubmit={event => { event.preventDefault(); void previewPlaylist(); }}>
        <label for={playlistInputId}>YouTube playlist URL or ID</label>
        <div class="playlist-actions">
          <input id={playlistInputId} type="text" bind:value={playlist} oninput={editPlaylist} disabled={mutating} maxlength="2048" />
          <button type="submit" disabled={mutating || linkPending === "preview" || !playlist.trim()}>
            {linkPending === "preview" ? "Reviewing…" : "Review playlist"}
          </button>
        </div>
      </form>
      <p class="state">When a song on this edition cannot play from its first source, it plays from the linked playlist. The matches are guesses, so check them.</p>
      {#if linked}
        <div class="playlist-actions">
          <span>Linked playlist · {linked.eligibleCount} of {linked.total} tracks</span>
          <button type="button" disabled={mutating} onclick={() => void unlinkPlaylist()}>Unlink playlist</button>
        </div>
      {/if}
      {#if review}
        <div class="playlist-review">
          <strong>{review.title}{review.owner ? ` · ${review.owner}` : ""}</strong>
          <p class="state">{review.artist} · {review.album} · {review.eligibleCount} of {review.total} tracks matched</p>
          <ol>
            {#each review.songs as song (song.index)}
              <li>
                <div class="about">
                  <strong>{song.index}. {song.title}</strong>
                  {#if song.position !== null || song.videoTitle}
                    <small>{[song.position === null ? null : `Playlist position ${song.position}`, song.videoTitle].filter(Boolean).join(" · ")}</small>
                  {/if}
                  <small>{song.usable ? "Usable for fallback" : song.reason || "No usable match"}</small>
                </div>
              </li>
            {/each}
          </ol>
          <div class="playlist-actions">
            <button type="button" onclick={resetReview}>Cancel review</button>
            <button class="primary" type="button" disabled={mutating || !review.reviewId || review.eligibleCount < 1} onclick={() => void savePlaylist()}>
              {linked && linked.id !== review.id ? "Replace linked playlist" : "Link playlist"}
            </button>
          </div>
        </div>
      {/if}
      {#if linkPending === "link" || linkPending === "unlink"}
        <p class="state" role="status">{linkPending === "link" ? "Linking playlist…" : "Unlinking playlist…"}</p>
      {/if}
      {#if linkError}<p class="state error" role="alert">{linkError}</p>{/if}
      {#if linkMessage}<p class="state" role="status">{linkMessage}</p>{/if}
    </section>
  {/if}
</Dialog>

<style>
  ul, ol { margin: 0; padding: 0; list-style: none; }
  /* The text keeps a readable width; actions that leave less room than that go below it. */
  li { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; padding: 10px 0; border-top: 1px solid var(--line); }
  li:first-child { border-top: 0; }
  .about { flex: 1 1 11rem; min-width: min(11rem, 100%); }
  .actions { display: flex; flex: none; align-items: center; gap: 10px; margin-inline-start: auto; }
  strong { display: block; font-weight: 600; overflow-wrap: anywhere; }
  small, .state, .in-use { color: var(--muted); font-size: .85rem; }
  small { display: block; overflow-wrap: anywhere; }
  .error { color: var(--danger); }
  .linked-playlist { margin-top: 14px; padding-top: 14px; border-top: 1px solid var(--line); }
  .linked-playlist label { display: block; margin-bottom: 6px; }
  .edition-playlist { margin: 0; padding: 0; border: 0; }
  .playlist-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .playlist-actions input { flex: 1 1 14rem; min-width: min(14rem, 100%); max-width: 100%; box-sizing: border-box; }
  .playlist-actions button { max-width: 100%; white-space: normal; }
  :global(.phone-dialog) .linked-playlist input { min-height: 44px; font-size: 1rem; }
  .playlist-review { margin: 12px 0; }
  :global(.phone .phone-actions) .playlist-actions button { width: auto; margin-top: 0; }
  /* A phone sheet makes its buttons as wide as the sheet; these stand beside text. */
  :global(.phone .phone-actions) .sources .actions button { width: auto; margin-top: 0; }
</style>
