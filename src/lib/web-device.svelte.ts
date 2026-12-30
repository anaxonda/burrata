import { downloadsBlocked, downloadToThisDevice, isIosHomeScreenApp, type ReadyDownload } from "./guest-store";
import { allowedFrom, loadMyPermissions, type Allowed, type MyPermissions } from "./my-permissions";
import { GuestCollections } from "./guest-collections";
import { getGuestPlaylistStore } from "./guest-playlists";
import { offerRemaining } from "./handoff";
import { SHARING_CLOSED, SHARING_RETRY_MS, type HttpTransport, type ZipRequest } from "./http-transport";
import { inAndroidApp } from "./android-app";
import { neededSaveWindow, openSaveWindow } from "./save-window";
import { ZipDownload } from "./zip-download.svelte";
import type { SavedClientSession } from "./playback-backend";
import { pageCapabilities } from "./page-capabilities";
import { PartyPlayer, partyTools } from "./party-player";
import { GuestPersonal } from "./guest-personal";
import { GuestStore } from "./guest-store";
import type { PartyGuestState } from "./party";
import type { PlayerState } from "./player-controller";
import type { WebPlayer } from "./web-player";

const dismissalKey = "burrata.web.dismissedOffers.v1";
function offerKey(saved: SavedClientSession): string {
  return JSON.stringify([saved.deviceId, saved.session.offerId ?? saved.updatedAt]);
}

function readDismissals(): string[] {
  try {
    const keys = JSON.parse(localStorage.getItem(dismissalKey) ?? "[]");
    if (Array.isArray(keys)) return keys.filter(key => typeof key === "string").slice(-50);
  } catch { /* storage unavailable */ }
  return [];
}

/**
 * What the browser (or desktop remote mode) offers about "this device": downloading a track to it, picking
 * the playback output, and continuing another device's session. The shell reads this; it does not draw an
 * overlay of its own. Null in the plain desktop app.
 */
class WebDevice {
  active = $state<{ player?: WebPlayer; http: HttpTransport; guest: boolean } | null>(null);
  /** Another device's saved session this device can take over, or null. */
  other = $state<SavedClientSession | null>(null);
  /** What the host lets this browser guest do (everything for owners and paired devices). */
  me = $state<MyPermissions | null>(null);
  party = $state.raw<PartyPlayer | null>(null);
  partyView = $state.raw<PartyGuestState | null>(null);
  partyState = $state.raw<PlayerState | null>(null);
  partyBusy = $state(false);
  get partyPage() {
    return this.party && pageCapabilities("party", null, this.partyView);
  }
  get allowed(): Allowed {
    const party = this.partyPage;
    if (party) return { ...allowedFrom({ kind: "party", permissions: null }),
      library: party.library ? "all" : party.hostPlaylists ? "selected" : "none",
      sharedLibrary: party.library, search: !!party.sources.length, beats: party.beats,
      browserPlaylists: party.browserPlaylists };
    // Until a guest's permissions are known (or when they cannot be fetched) nothing is allowed.
    return allowedFrom(this.me ?? (this.active?.guest ? { kind: "guest", permissions: null } : null));
  }
  /** Paired browsers learn their available tools from the server at startup. */
  hostTool(tool: string): boolean {
    return !this.active?.guest && this.active?.http?.allows?.(tool) !== false;
  }
  get canAddToPlaylist(): boolean {
    return this.active?.guest ? this.allowed.browserPlaylists || this.allowed.editPlaylists !== "none"
      : this.hostTool("append_playlist_entries");
  }
  get canDownloadAlbum(): boolean {
    return this.active?.guest ? this.allowed.saveToDevice : this.hostTool("download_on_server");
  }
  /** Whether "Download as zip" works here: in a web page whose listener may keep songs. */
  get canZip(): boolean {
    return Boolean(this.active) && this.allowed.saveToDevice && this.me?.kind !== "party" && !inAndroidApp()
      && !(typeof window !== "undefined" && window.__TAURI__?.core);
  }
  /** Set once a guest's access has ended (expired or revoked); the shell shows it instead of reloading. */
  ended = $state("");
  /** The host closed sharing: the access still stands, so keep what is shown and try again. */
  sharingClosed = $state(false);
  /** The last failed action, for the shell to show once. */
  error = $state("");
  /** A one-line hint about the last download to this device (plain-http browsers warn about it). */
  downloadHint = $state("");
  /** The last download to this device that failed, for the shell to offer again. */
  downloadFailure = $state<{ trackId: string; message: string } | null>(null);
  /** A finished download that iOS only takes from a new tap. */
  downloadReady = $state.raw<ReadyDownload | null>(null);
  /** Several songs as one file. */
  readonly zip = new ZipDownload();
  private download: AbortController | null = null;
  private dismissed = readDismissals();
  private expiry: ReturnType<typeof setTimeout> | undefined;
  private request = 0;
  private permissionsRequest = 0;
  private permissionFailures = 0;
  private stop: (() => void) | null = null;

  /** Attach before mounting App. This session never installs a local playback backend. */
  attachParty(http: HttpTransport, hostId: string, interval = 3000) {
    this.detach();
    this.ended = "";
    this.sharingClosed = false;
    this.active = { http, guest: true };
    this.me = { kind: "party", permissions: null };
    http.setGuest(true);
    http.setGuestPermissions(null);
    const store = new GuestStore(localStorage, hostId, undefined, message => this.error = message);
    const player = this.party = new PartyPlayer(
      (tool, args, signal) => http.callTool(tool, args, false, signal),
      (track, partyName) => store.recordPlay({ ...track, provenance: { partyName } }));
    // The listening-only visibility endpoint cannot be used by a party token.
    const personal = new GuestPersonal(store, async ids => {
      const view = this.partyView;
      const shown = new Set([view?.nowPlaying?.track.id, ...view?.queue?.map(row => row.track.id) ?? [],
        ...view?.history?.map(row => row.id) ?? []]);
      const sources = player.page.sources;
      return { visible: ids.filter(id => shown.has(id) || sources.includes(id.split(":")[0]!)), tracks: [] };
    });
    let grant = "";
    const unsubscribe = player.subscribe(state => {
      this.partyState = state;
      this.partyBusy = player.busy;
      this.partyView = player.view;
      this.ended = player.ended;
      const page = player.page;
      const key = JSON.stringify([player.ended, player.view?.grantRevision, page.sources, page.library, page.hostPlaylists, page.catalogPages, page.lyrics, page.beats, page.personal]);
      if (grant === key) return;
      grant = key;
      http.setPartyTools(player.ended ? [] : partyTools(page));
      personal.permissionsChanged();
      http.setGuestPersonal(page.personal ? personal : null);
      http.setGuestCollections(page.browserPlaylists ? new GuestCollections(getGuestPlaylistStore()) : null);
    });
    this.stop = () => {
      unsubscribe();
      player.dispose();
      http.setPartyTools([]);
      http.setGuestPersonal(null);
      http.setGuestCollections(null);
      this.party = this.partyView = this.partyState = this.me = null;
    };
    player.start(interval);
  }

  attach(player: WebPlayer, http: HttpTransport, guest: boolean): void {
    this.detach();
    this.active = { player, http, guest };
    const refresh = () => {
      if (document.hidden) return;
      void this.refreshOther();
      if (guest) void this.refreshGuestPermissions();
    };
    void this.refreshOther();
    this.me = null;
    this.sharingClosed = false;
    let retry: ReturnType<typeof setInterval> | undefined;
    const closed = () => {
      this.sharingClosed = true;
      retry ??= setInterval(() => {
        void this.refreshGuestPermissions().then(() => {
          if (this.sharingClosed) return;
          clearInterval(retry); retry = undefined;
          window.dispatchEvent(new Event("burrata:guest-playlists-changed"));
        });
      }, SHARING_RETRY_MS);
    };
    if (guest) window.addEventListener("burrata:guest-sharing-closed", closed);
    if (guest) void this.refreshGuestPermissions();
    document.addEventListener("visibilitychange", refresh);
    const timer = setInterval(refresh, 15_000);
    // A newly shared playlist must not wait for a reload: the lists read again once the new switches are in.
    const changed = () => void this.refreshGuestPermissions().then(() => { window.dispatchEvent(new Event("burrata:guest-playlists-changed")); });
    if (guest) window.addEventListener("burrata:guest-permissions-changed", changed);
    const unlisten: Array<() => void> = [];
    let detached = false;
    // The server ends the event stream for closed sharing and a restart as well as for a removed guest,
    // so ask which it was. Only "no session" means the access has ended.
    let ask: ReturnType<typeof setTimeout> | undefined;
    const confirmEnded = async () => {
      clearTimeout(ask);
      try {
        const session = await http.probeSession();
        if (detached) return;
        if (!session) this.ended = "Your guest access has ended.";
        else changed();
      } catch (failure) {
        if (detached) return;
        if ((failure as { code?: string } | null)?.code === SHARING_CLOSED) closed();
        else ask = setTimeout(() => void confirmEnded(), SHARING_RETRY_MS);
      }
    };
    if (guest) {
      void http.listenServer("guest-permissions-changed", changed).then(off => detached ? off() : unlisten.push(off)).catch(() => undefined);
      void http.listenServer("guest-access-ended", () => void confirmEnded()).then(off => detached ? off() : unlisten.push(off)).catch(() => undefined);
    }
    this.stop = () => { document.removeEventListener("visibilitychange", refresh); clearInterval(timer); clearInterval(retry); clearTimeout(ask); window.removeEventListener("burrata:guest-sharing-closed", closed); detached = true; unlisten.forEach(off => off()); window.removeEventListener("burrata:guest-permissions-changed", changed); };
  }

  async refreshGuestPermissions() {
    const active = this.active;
    if (!active?.guest || this.party) return;
    const request = ++this.permissionsRequest;
    const me = await loadMyPermissions((tool, args) => active.http.callTool(tool, args as Record<string, unknown>));
    if (me?.expiresAt && me.expiresAt * 1000 <= Date.now()) { this.ended = "Your guest access has ended."; return; }
    // Closed sharing is not a lost permission: the guest's own playlists stay.
    if (!me && this.sharingClosed) return;
    if (me) this.sharingClosed = false;
    if (request === this.permissionsRequest && this.active?.http === active.http && !me) {
      // Fail closed: two refreshes in a row without an answer drop what the guest was shown.
      if (++this.permissionFailures >= 2) { this.me = null; active.http.setGuestPermissions(null); active.http.setGuestCollections(null); }
      return;
    }
    this.permissionFailures = 0;
    if (request === this.permissionsRequest && this.active?.http === active.http && me) {
      this.me = me;
      active.http.setGuestPermissions(me.permissions);
      active.http.setGuestCollections(me.permissions?.browserPlaylists ? new GuestCollections(getGuestPlaylistStore()) : null);
    }
  }

  detach(): void {
    this.stop?.();
    this.stop = null;
    this.clearDownload();
    this.zip.clear();
    this.active?.player?.disconnect?.();
    this.active = null;
    this.request++;
    this.show(null);
  }

  private show(other: SavedClientSession | null): void {
    clearTimeout(this.expiry);
    const remaining = other && this.active?.player && offerRemaining(other, this.active.player.deviceId);
    if (!other || !remaining || this.dismissed.includes(offerKey(other))) {
      this.other = null;
      return;
    }
    this.other = other;
    this.expiry = setTimeout(() => this.show(null), remaining);
  }

  dismiss(other = this.other): void {
    if (!other) return;
    this.dismissed = [...this.dismissed, offerKey(other)].slice(-50);
    try { localStorage.setItem(dismissalKey, JSON.stringify(this.dismissed)); } catch { /* keep in memory */ }
    if (this.other && offerKey(this.other) === offerKey(other)) this.show(null);
  }

  private async refreshOther(): Promise<void> {
    const active = this.active;
    if (!active?.player) return;
    const request = ++this.request;
    let other = null;
    try { other = await active.player.otherSession(); } catch { /* offline */ }
    if (this.request === request) this.show(other);
  }

  async continueHere(): Promise<void> {
    const active = this.active, other = this.other;
    if (!active?.player || !other) return;
    this.error = "";
    try {
      await active.player.continueHere(other);
      if (active === this.active) this.dismiss(other);
    } catch (failure) {
      this.error = failure instanceof Error ? failure.message : String(failure);
    }
  }

  /** Drop the download being prepared, on the server too, and what is shown about the last one. */
  clearDownload(): void {
    this.download?.abort();
    this.download = null;
    this.downloadHint = "";
    this.downloadFailure = null;
    this.downloadReady = null;
  }

  /** The selected songs: one as it is, several as a zip file. */
  async downloadSelection(tracks: ZipRequest["tracks"]): Promise<void> {
    if (tracks.length === 1) return this.downloadTrack(tracks[0].id, tracks[0].title);
    await this.downloadZip({ kind: "tracks", name: "Selected songs", tracks });
  }

  /** Several songs as one zip file. */
  async downloadZip(request: ZipRequest): Promise<void> {
    const active = this.active;
    if (!active || !request.tracks.length) return;
    this.error = this.zip.running ? "A zip file is already being prepared. Wait for it or cancel it first." : "";
    if (this.error) return;
    const port = neededSaveWindow(active.http.saveWindowPort);
    if (port) return this.saveInWindow(port, "zip", request.name, () => ({ zip: request }));
    // Asked before the server starts any work.
    const blocked = downloadsBlocked();
    if (blocked) { this.clearDownload(); this.downloadHint = blocked; return; }
    await this.zip.start(active.http, request, {
      safari: active.player?.safari === true,
      onReady: ready => { this.downloadReady = ready; this.downloadHint = "The download is ready."; },
      doneHint: () => isIosHomeScreenApp() || active.player?.safari ? "" : insecureDownloadHint(),
    });
  }

  /** Songs that still have to be loaded, as one zip file. Call it directly in the tap. False: there are none. */
  async downloadZipOf({ kind, name }: Pick<ZipRequest, "kind" | "name">, load: () => Promise<ZipRequest["tracks"]>): Promise<boolean> {
    const port = this.zip.running ? null : neededSaveWindow(this.active?.http.saveWindowPort);
    let tracks: ZipRequest["tracks"] = [];
    const zip = async () => {
      tracks = await load();
      return tracks.length ? { zip: { kind, name, tracks } } : {};
    };
    if (port) await this.saveInWindow(port, "zip", name, zip);
    else {
      const wanted = await zip();
      if (wanted.zip) void this.downloadZip(wanted.zip);
      return Boolean(wanted.zip);
    }
    return tracks.length > 0 || Boolean(this.downloadReady);
  }

  /** From here on the window shows how it goes, also what goes wrong. */
  private async saveInWindow(port: number, kind: "song" | "zip", name: string, what: () => SaveWanted | Promise<SaveWanted>): Promise<void> {
    const active = this.active;
    this.clearDownload();
    if (!active) return;
    const ticket = openSaveWindow(port, kind, name);
    if (!ticket) {
      // The tap was too long ago for iOS; a new one is needed.
      this.downloadReady = { share: async () => { void this.saveInWindow(port, kind, name, what); return true; } };
      this.downloadHint = "Tap Save to start the download.";
      return;
    }
    const tell = (wanted: SaveWanted) => active.http.nameSaveWindow(ticket, wanted, active.player?.safari === true).catch(() => undefined);
    let wanted: SaveWanted;
    try { wanted = await what(); }
    catch (failure) { void tell({}); throw failure; }
    await tell(wanted);
  }

  /** `title` is what the save window shows. */
  async downloadTrack(trackId: string, title = ""): Promise<void> {
    const active = this.active;
    if (!active) return;
    this.error = "";
    this.clearDownload();
    const port = neededSaveWindow(active.http.saveWindowPort);
    if (port) return this.saveInWindow(port, "song", title, () => ({ trackId }));
    const blocked = downloadsBlocked();
    if (blocked) { this.downloadHint = blocked; return; }
    const download = this.download = new AbortController();
    const { signal } = download;
    const current = () => this.download === download;
    this.downloadHint = "Preparing the download; it can take a few seconds to start.";
    try {
      const ready = await downloadToThisDevice(trackId, {
        sign: (id) => active.http.signStream(id, {}, signal),
        prepare: (url) => active.http.prepareDownload(url, signal),
        safari: active.player?.safari === true,
        signal,
      });
      if (!current()) return;
      this.downloadReady = ready;
      this.downloadHint = ready ? "The download is ready." : isIosHomeScreenApp() || active.player?.safari ? "" : insecureDownloadHint();
    } catch (failure) {
      if (!current()) return;
      this.downloadHint = "";
      this.downloadFailure = { trackId, message: failure instanceof Error ? failure.message : String(failure) };
    } finally {
      if (current()) this.download = null;
    }
  }
}

/** What a save window is to save; nothing: the songs could not be loaded. */
type SaveWanted = { trackId?: string; zip?: ZipRequest };

/** Chrome warns "File can't be downloaded securely" for downloads from a plain-http page (local links are not https). */
export function insecureDownloadHint(protocol: string = typeof location === "undefined" ? "https:" : location.protocol): string {
  return protocol === "http:" ? "Your browser may warn because this local link isn't https; choose Keep." : "";
}

export const webDevice = new WebDevice();
