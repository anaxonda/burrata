import { downloadsBlocked, downloadToThisDevice, isIosHomeScreenApp, type ReadyDownload } from "./guest-store";
import { allowedFrom, loadMyPermissions, type Allowed, type MyPermissions } from "./my-permissions";
import { GuestCollections } from "./guest-collections";
import { getGuestPlaylistStore } from "./guest-playlists";
import { offerRemaining } from "./handoff";
import { SHARING_CLOSED, SHARING_RETRY_MS, type HttpTransport } from "./http-transport";
import type { SavedClientSession } from "./playback-backend";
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
  active = $state<{ player: WebPlayer; http: HttpTransport; guest: boolean } | null>(null);
  /** Another device's saved session this device can take over, or null. */
  other = $state<SavedClientSession | null>(null);
  /** What the host lets this browser guest do (everything for owners and paired devices). */
  me = $state<MyPermissions | null>(null);
  get allowed(): Allowed {
    // Until a guest's permissions are known (or when they cannot be fetched) nothing is allowed.
    return allowedFrom(this.me ?? (this.active?.guest ? { kind: "guest", permissions: null } : null));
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
  private download: AbortController | null = null;
  private dismissed = readDismissals();
  private expiry: ReturnType<typeof setTimeout> | undefined;
  private request = 0;
  private permissionsRequest = 0;
  private permissionFailures = 0;
  private stop: (() => void) | null = null;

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
    if (!active?.guest) return;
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
    this.active?.player.disconnect?.();
    this.active = null;
    this.request++;
    this.show(null);
  }

  private show(other: SavedClientSession | null): void {
    clearTimeout(this.expiry);
    const remaining = other && this.active && offerRemaining(other, this.active.player.deviceId);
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
    if (!active) return;
    const request = ++this.request;
    let other = null;
    try { other = await active.player.otherSession(); } catch { /* offline */ }
    if (this.request === request) this.show(other);
  }

  async continueHere(): Promise<void> {
    const active = this.active, other = this.other;
    if (!active || !other) return;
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

  async downloadTrack(trackId: string): Promise<void> {
    const active = this.active;
    if (!active) return;
    this.error = "";
    this.clearDownload();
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
      this.downloadHint = ready ? "The download is ready." : isIosHomeScreenApp() ? "" : insecureDownloadHint();
    } catch (failure) {
      if (!current()) return;
      this.downloadHint = "";
      this.downloadFailure = { trackId, message: failure instanceof Error ? failure.message : String(failure) };
    } finally {
      if (current()) this.download = null;
    }
  }
}

/** Chrome warns "File can't be downloaded securely" for downloads from a plain-http page (local links are not https). */
export function insecureDownloadHint(protocol: string = typeof location === "undefined" ? "https:" : location.protocol): string {
  return protocol === "http:" ? "Your browser may warn because this local link isn't https; choose Keep." : "";
}

export const webDevice = new WebDevice();
