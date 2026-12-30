import { partyArtworkSources } from "./catalog-artwork";
import type { NativeCommand } from "./native-playback";
import { pageCapabilities } from "./page-capabilities";
import { addBlockedReason, rememberParty, savePartyName, type PartyGuestState, type PartyItem } from "./party";
import type { PlayerController, PlayerState } from "./player-controller";
import type { Track } from "./types";

type Request = <T>(tool: string, args: Record<string, unknown>, signal: AbortSignal) => Promise<T>;
export const PARTY_ADD = "Add to party queue";

export function partyTrack({ track, duration }: PartyItem): Track {
  return { ...track, title: track.title || "Unknown track", artist: track.artist ?? "",
    durationSeconds: track.durationSeconds || duration,
    provider: track.provider ?? "", providerId: "", sourceUrl: "", favorite: false,
    artworkUrl: partyArtworkSources(track)[0], provenance: {} } as Track;
}

/** One poll and one clock for all views. Never replay a mutation after losing its response. */
export class PartyPlayer implements PlayerController {
  private listeners = new Set<(state: PlayerState | null) => void>();
  private read?: AbortController;
  private write?: AbortController;
  private reconciling = false;
  failure: unknown;
  private sample?: PlayerState;
  private sampledAt = 0;
  private heard?: string | null;
  private revision = 0;
  private stop?: () => void;
  view: PartyGuestState | null = null;
  ended = "";
  playlist: ReturnType<typeof rememberParty> = null;

  constructor(private request: Request, private record?: (track: Track, name: string) => void,
    private clock = () => performance.now()) {}

  get state(): PlayerState | null {
    const s = this.sample;
    if (!s) return null;
    const elapsed = s.connected ? Math.max(0, this.clock() - this.sampledAt) / 1000 : 0;
    const position = s.position + (s.status === "playing" ? elapsed : 0);
    return { ...s, position: Math.min(s.duration || Infinity, position),
      you: s.you && { ...s.you, nextAddInSeconds: Math.max(0, s.you.nextAddInSeconds - Math.floor(elapsed)) } };
  }

  get page() { return pageCapabilities("party", null, this.sample?.connected ? this.view : null); }
  get busy() { return !!this.write || this.reconciling; }
  get blocked() {
    const you = this.state?.you;
    return addBlockedReason(you, you?.nextAddInSeconds ?? 0) ||
      (!this.page.add || !you?.canAdd ? you?.reason || "Playback unavailable" : undefined);
  }

  get actions(): PlayerController["actions"] {
    const s = this.state, page = this.page;
    if (!s?.connected || this.busy) return {};
    const actions: PlayerController["actions"] = {};
    if (!this.blocked) {
      actions.play = actions.append = { label: PARTY_ADD };
      if (page.playNext) actions.playNext = { label: "Play next" };
    }
    if (page.removeOwn || page.manageParty) actions.remove = { label: "Remove" };
    if (!s.track) return actions;
    if (page.pause || page.manageParty) actions[s.paused ? "resume" : "pause"] = { label: s.paused ? "Resume" : "Pause" };
    if (page.manageParty || page.skip === "direct") actions.next = { label: "Skip" };
    else if (page.skip === "vote" && s.skip && s.you) actions.next = s.you.votedToSkip
      ? { label: "Voted", disabledReason: "Voted" }
      : { label: `Vote to skip · ${s.skip.votes} of ${s.skip.needed}` };
    return actions;
  }

  subscribe(receive: (state: PlayerState | null) => void) {
    this.listeners.add(receive);
    receive(this.state);
    return () => this.listeners.delete(receive);
  }

  private publish() {
    const state = this.state;
    for (const listener of this.listeners) listener(state);
  }

  start(interval = 3000) {
    if (this.stop || this.ended) return;
    const refresh = () => { if (!this.read && !this.busy) void this.refresh(); };
    const poll = setInterval(refresh, interval);
    const tick = setInterval(() => this.publish(), 500);
    window.addEventListener("focus", refresh);
    window.addEventListener("online", refresh);
    document.addEventListener("visibilitychange", refresh);
    this.stop = () => {
      clearInterval(poll);
      clearInterval(tick);
      window.removeEventListener("focus", refresh);
      window.removeEventListener("online", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
    refresh();
  }

  dispose() {
    this.stop?.();
    this.stop = undefined;
    this.read?.abort();
    this.write?.abort();
    this.read = this.write = undefined;
    this.reconciling = false;
    this.view = null;
    this.sample = undefined;
    this.publish();
    this.listeners.clear();
  }

  async refresh() {
    if (this.ended || this.write) return;
    this.read?.abort();
    const read = this.read = new AbortController();
    const timer = setTimeout(() => read.abort(), 15000);
    try {
      const view = await this.request<PartyGuestState>("get_party_state", {}, read.signal);
      if (this.read !== read) return;
      if (view?.active === false) {
        this.ended = "The party has ended.";
        return this.dispose();
      }
      if (!view?.active) throw new Error();
      const item = view.nowPlaying;
      const rows = [...(item ? [item] : []), ...view.queue ?? []];
      const queue = rows.map(partyTrack);
      const paused = !item || view.status === "paused" || !!item.paused;
      const status = !item ? "idle" : paused ? "paused" : view.status === "buffering" || view.status === "resolving" ? view.status : "playing";
      this.failure = undefined;
      this.sampledAt = this.clock();
      this.view = view;
      this.sample = {
        connected: true, revision: ++this.revision, queue, queueEntryIds: rows.map(row => row.entryId),
        queueTotal: (view.queueTotal ?? view.queue?.length ?? 0) + Number(!!item),
        currentIndex: item ? 0 : -1, queueOffset: 0, track: item ? queue[0]! : null, entryId: item?.entryId,
        paused, status, position: item?.position ?? 0, duration: item?.duration || item?.track.durationSeconds || 0,
        skip: view.skip, you: view.you,
      };
      const name = view.partyName || view.settings?.hostName || "Party";
      this.playlist = rememberParty(name, view.history);
      if (status === "playing" && item && item.started !== false && this.heard !== item.entryId && this.page.personal) {
        this.heard = item.entryId;
        this.record?.(queue[0]!, name);
      }
    } catch (failure) {
      if (this.read !== read) return;
      const error = failure as { status?: number; code?: string } | null;
      if (error?.status === 401 || error?.code === "NOT_FOUND") {
        this.ended = "You are no longer in this party. Ask the host for the link again.";
        return this.dispose();
      }
      this.failure = failure;
      const last = this.state;
      if (last) this.sample = { ...last, connected: false, paused: true };
    } finally {
      clearTimeout(timer);
      if (this.read === read) { this.read = undefined; this.reconciling = false; this.publish(); }
    }
  }

  supports(cmd: NativeCommand) {
    const actions = this.actions;
    switch (cmd.action) {
      case "queue":
      case "play": {
        const track = cmd.tracks[cmd.action === "play" ? cmd.index : 0];
        return !!track && !["radio", "internet-radio", "radioparadise"].includes(track.provider)
          && (cmd.action === "play" ? !!actions.play : cmd.tracks.length === 1 &&
            (cmd.mode === "append" ? !!actions.append : cmd.mode === "next" && !!actions.playNext));
      }
      case "remove": {
        const current = this.view?.nowPlaying;
        const row = current && cmd.index === 0 ? current : this.view?.queue?.[cmd.index - (current ? 1 : 0)];
        return !!actions.remove && !!row && (row === current ? row.removable === true :
          this.page.manageParty || (row.removable ?? row.own) === true);
      }
      default: return !!actions[cmd.action] && !actions[cmd.action]?.disabledReason;
    }
  }

  async rename(name: string) {
    if (!this.sample?.connected || !name.trim() || this.busy) throw new Error("Could not change your name.");
    await this.mutate(async send => {
      const result = await send<{ name: string }>("party_rename_self", { name: name.trim() });
      savePartyName(result.name);
    });
  }

  // Guest controls follow the party rule even when the guest also has host controls.
  private async guestSkip(signal?: AbortSignal) {
    const mode = this.page.skip;
    if (!this.supports({ action: "next" }) || mode === "off" ||
        (mode === "vote" && (!this.sample?.skip || !this.sample.you || this.sample.you.votedToSkip))) {
      throw new Error("Could not vote.");
    }
    await this.mutate(async send => {
      await send("party_vote_skip");
    }, signal);
  }

  async command(cmd: NativeCommand, signal?: AbortSignal) {
    if (cmd.action === "next" && !this.page.manageParty) return this.guestSkip(signal);
    if (!this.supports(cmd)) throw new Error(this.blocked || "Playback unavailable");
    await this.mutate(async send => {
      if (cmd.action === "play" || cmd.action === "queue") {
        const track = cmd.tracks[cmd.action === "play" ? cmd.index : 0]!;
        await send("party_add_to_queue", { trackId: track.id, ...(cmd.action === "queue" && cmd.mode === "next" ? { playNext: true } : {}) });
      } else if (cmd.action === "remove" || this.page.manageParty) {
        const entryId = cmd.action === "remove" ? this.sample?.queueEntryIds?.[cmd.index] : this.sample?.entryId;
        const { partyId, revision } = await send<{ partyId: string; revision: number }>("party_control", { action: "state" });
        const action = cmd.action === "remove" && !this.page.manageParty ? "removeOwn" :
          cmd.action === "pause" || cmd.action === "resume" ? "pause" : "drop";
        await send("party_control", { action, partyId, revision, entryId, ...(action === "pause" ? { paused: cmd.action === "pause" } : {}) });
      } else await send("party_set_paused", { paused: cmd.action === "pause" });
    }, signal);
  }

  private async mutate(work: (send: <T>(tool: string, args?: Record<string, unknown>) => Promise<T>) => Promise<void>, signal?: AbortSignal) {
    if (signal?.aborted) throw signal.reason ?? new DOMException("Aborted", "AbortError");
    this.read?.abort();
    this.read = undefined;
    const write = this.write = new AbortController();
    const abort = () => write.abort();
    signal?.addEventListener("abort", abort);
    const timer = setTimeout(abort, 15000);
    const send = async <T>(tool: string, args = {}) => {
      const result = await this.request<T>(tool, args, write.signal);
      if (write.signal.aborted) throw write.signal.reason ?? new DOMException("Aborted", "AbortError");
      return result;
    };
    this.publish();
    try {
      await work(send);
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      if (this.write === write) {
        this.reconciling = true;
        this.write = undefined;
        await this.refresh();
      }
    }
  }
}

/** Only normal page reads in the party tier. The server scopes every entity and track. */
export function partyTools(page: PartyPlayer["page"]) {
  return ["get_party_state", "get_capabilities", "party_control", "party_rename_self",
    "party_add_to_queue", "party_vote_skip", "party_set_paused",
    ...(page.sources.length || page.library || page.hostPlaylists ? ["search_source", "search_tracks", "catalog_artist_suggestions"] : []),
    ...(page.hostPlaylists ? ["list_playlists", "list_collections", "get_playlist", "get_playlist_artwork"] : []),
    ...(page.library || page.hostPlaylists ? ["get_track", "get_tracks", "list_tracks_page", "ui_list_tracks_page"] : []),
    ...(page.library ? ["get_library_entity", "list_library_entity_tracks", "ui_list_library_entities"] : []),
    ...(page.beats ? ["get_stream_beats"] : []),
    ...(page.lyrics ? ["get_lyrics", "search_lyric_candidates", "select_lyric_candidate"] : []),
    ...(page.catalogPages ? ["search_albums", "search_artists", "get_artist_profile", "get_artist_releases",
      "get_artist_tracks", "get_artist_artwork", "get_artist_collaborations", "get_release_tracks",
      "get_release_editions", "lookup_recording_artwork", "resolve_track_album", "get_cached_track_album",
      "catalog_artist_crosswalk", "catalog_search_identity_links", "catalog_search_release_links",
      "resolve_bandcamp_artist_alias", "resolve_classical_work_composer", "resolve_youtube_display_artist",
      "get_artist_discography", "get_artist_top_tracks"] : [])];
}
