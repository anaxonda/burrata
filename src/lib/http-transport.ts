import type { GuestRadioFavorite } from "./guest-radio";
import { WEB_EMPTY_RESULTS, supportsOnWeb, toolFor } from "./http-commands";
import { SHARED_ONLY_TOOLS } from "./shared-tools";
import { withDeadline } from "./deadline";
import { pickAndroidBackupFile } from "./android-backup";
import { saveTextFile } from "./save-text-file";
import { CLIENT_HEADER, checkResponse, clientHeaderValue } from "./server-version";
import type { NativeCommand } from "./native-playback";
import type { UnverifiedUpload } from "./web-playback";
import type { PlaybackBackend } from "./playback-backend";
import type { Collection, Track } from "./types";
import type { Transport, TransportCapabilities, TransportEvent, TransportHandler } from "./transport";

/** Header every browser POST carries; a cross-site form cannot set it. */
export const CSRF_HEADER = "X-Burrata-Request";

import { notSharedMessage } from "./not-shared";
import { missingArtist, refusedLocally } from "./guest-gate";
import { spotifyPlaybackMessage } from "./spotify-playback-errors";
import type { GuestCollections } from "./guest-collections";
import type { GuestPersonal } from "./guest-personal";
import type { GuestSwitches } from "./my-permissions";

const GUEST_CALL_SLOTS = 4;
/** Together longer than the server's 10-second window. */
const GUEST_RETRY_DELAYS_MS = [1_000, 3_000, 7_000];

/** How long the server may take to list an artist's library for a Play. */
export const PLAY_LOOKUP_TIMEOUT_MS = 30_000;

export class WebCallError extends Error {
  constructor(
    message: string,
    readonly code: string,
    readonly status = 200,
  ) {
    super(message);
    this.name = "WebCallError";
  }
}

/** What people read when the server cannot be reached, whatever the browser calls the failure. */
export const UNREACHABLE_TEXT = "Server not reachable. Check the connection and try again.";

/** `fetch`, with a request that never got an answer reported in plain words. Cancelled requests stay as they are. */
export function reachableFetch(fetchImpl: typeof fetch = (...args) => fetch(...args)): typeof fetch {
  return async (input, init) => {
    try {
      return await fetchImpl(input, init);
    } catch (failure) {
      if (init?.signal?.aborted || (failure as { name?: unknown } | null)?.name === "AbortError") throw failure;
      const error = new WebCallError(UNREACHABLE_TEXT, "UNREACHABLE", 0);
      // Pages show `String(failure)`: with no name that is the sentence alone.
      error.name = "";
      throw error;
    }
  };
}

/** Songs to download as one zip file, in order. */
export interface ZipRequest {
  name: string;
  kind: "album" | "playlist" | "tracks";
  tracks: readonly { id: string; title?: string; artist?: string }[];
}

const zipBody = ({ name, kind, tracks }: ZipRequest, safari: boolean) =>
  ({ name, kind, ...(safari ? { format: "safari" } : {}), tracks: tracks.map(({ id, title, artist }) => ({ id, title, artist })) });

interface ZipProgress {
  id: string;
  state: "running" | "ready" | "failed";
  done: number;
  total: number;
  failed: number;
  size?: number;
  downloadUrl?: string;
  error?: { code?: string; message?: string };
}

const ZIP_POLL_MS = 1000;
/** How long the server may be out of reach before a zip file is given up. */
const ZIP_UNREACHABLE_MS = 60_000;

export interface DeletionConfirmation {
  playlistName?: string;
  songCount?: number;
  undoGuestRemoval?: boolean;
  tool: string;
  /** What the refused call asked to delete. */
  args?: Record<string, unknown>;
  /** The server's dry-run preview of what would be deleted (shape varies by tool). */
  preview: unknown;
}

export interface HttpTransportOptions {
  /** Second step of a remote deletion: ask the person, true to go ahead. Without it, deletions stay refused. */
  confirmDeletion?: (request: DeletionConfirmation) => Promise<boolean>;
  /** Origin of the daemon; "" (default) means same origin as the page. */
  base?: string;
  fetch?: typeof fetch;
  EventSource?: typeof EventSource;
  /** Called when the daemon answers 401 (the cookie session ended). */
  onUnauthorized?: () => void;
  /** Called when the daemon says guest sharing is closed: the session may work again once it reopens. */
  onSharingClosed?: () => void;
  /** Called when the server dropped events for this stream: refetch state. */
  onLagged?: (event: string) => void;
  /** Delay before re-opening a closed event stream. */
  reconnectDelayMs?: number;
  guest?: boolean;
  /**
   * This page is the app's own embedded owner session (the Android shell's WebView, talking to its own daemon on loopback).
   * It may run the local-only tools (restore, reset); a network browser never can. The daemon enforces the same rule.
   */
  embedded?: boolean;
  /** Called when the server's version needs an update (error) or merely differs (warning). Once per distinct message. */
  onVersion?: (check: { level: "warning" | "error"; message: string }) => void;
  /** Opens a web link (default: `window.open` with noopener). */
  openWindow?: (url: string) => void;
  /**
   * Saves generated text (default: `saveTextFile`, a browser download or the Android app's save dialog). May resolve
   * to the name the person chose, or to `null` when they cancel.
   */
  download?: (fileName: string, text: string) => void | Promise<string | null | void>;
}

/**
 * Desktop UI commands the app's own embedded session runs through the tools of the same flow (the picker is the
 * Android document picker, the confirmation is the app's own). A network browser never gets them.
 */
export const EMBEDDED_ONLY_COMMANDS: ReadonlySet<string> = new Set([
  "inspect_backup",
  "restore_backup",
  "reset_application_settings",
  "clear_playback_history",
]);

/** A Tauri `Option` and an absent JSON property mean the same: drop top-level nulls. */
export function withoutNulls(args: Record<string, unknown>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(args).filter(([, value]) => value !== null && value !== undefined));
}

interface Envelope {
  isError?: boolean;
  structuredContent?: {
    result?: unknown;
    error?: { code?: string; message?: string };
  };
  error?: { code?: string; message?: string };
}

/** `Transport` over the daemon's HTTP API: POST /v1/call + /v1/events (SSE). */
export class HttpTransport implements Transport {
  private readonly base: string;
  private readonly fetchImpl: typeof fetch;
  private readonly sourceImpl: typeof EventSource | undefined;
  private guest: boolean;
  private embedded: boolean;
  private hostPlaybackEngine?: boolean;
  private readonly subscribers = new Map<string, Set<TransportHandler<unknown>>>();
  private source: EventSource | null = null;
  private streamNames = "";
  private lastSeq: number | null = null;
  private streamTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private playback: PlaybackBackend | null = null;

  constructor(private readonly options: HttpTransportOptions = {}) {
    this.base = (options.base ?? "").replace(/\/$/, "");
    this.fetchImpl = reachableFetch(options.fetch);
    this.sourceImpl = options.EventSource ?? (typeof EventSource === "undefined" ? undefined : EventSource);
    this.guest = options.guest ?? false;
    this.embedded = options.embedded ?? false;
  }

  setEmbedded(embedded: boolean): void {
    this.embedded = embedded;
  }

  private guestSwitches: GuestSwitches | null = null;
  private guestCollections: GuestCollections | null = null;

  /** Browser-kept playlists, shown as ordinary collections (guest only). */
  setGuestCollections(collections: GuestCollections | null): void {
    this.guestCollections = collections;
  }

  private guestPersonal: GuestPersonal | null = null;

  /** A web guest's own listening history and likes, kept in this browser. Their commands never reach the server. */
  setGuestPersonal(personal: GuestPersonal | null): void {
    this.guestPersonal = personal;
  }

  guestPermissionsChanged(): void {
    this.guestPersonal?.permissionsChanged();
  }

  /** Whether another tab's `storage` event changed this guest's likes. */
  isGuestLikeKey(key: string | null): boolean {
    return Boolean(this.guestPersonal?.isLikeKey(key));
  }

  guestRadioFavorites(): GuestRadioFavorite[] {
    return this.guestPersonal?.radioFavorites() ?? [];
  }

  setGuestRadioFavorite(station: GuestRadioFavorite, saved: boolean): boolean {
    return this.guestPersonal?.setRadioFavorite(station, saved) ?? false;
  }

  isGuestRadioFavoriteKey(key: string | null): boolean {
    return this.guestPersonal?.isRadioFavoriteKey(key) ?? false;
  }

  /** The plays this browser keeps for the guest, shown or not; null for anyone else. */
  guestStoredPlays(): number | null {
    return this.guestPersonal?.storedPlays() ?? null;
  }

  /** What the host shares with this guest; reads it will certainly refuse are not sent. */
  setGuestPermissions(perms: GuestSwitches | null): void {
    this.guestSwitches = perms;
  }

  setGuest(guest: boolean): void {
    this.guest = guest;
  }

  setHostPlaybackEngine(available: boolean): void {
    this.hostPlaybackEngine = available;
  }

  /** Cancel pending page reads when the party changes its grants. */
  private partyScope?: AbortController;
  setPartyTools(names: string[]) {
    this.partyScope?.abort();
    this.partyScope = new AbortController();
    this.setVisibleTools(names);
  }

  /** Tools this token's tier may call (from get_capabilities). Others are refused here with a plain message. */
  private visibleTools: Set<string> | null = null;

  setVisibleTools(names: Iterable<string> | null): void {
    this.visibleTools = names ? new Set(names) : null;
  }

  /** Whether this session may call `tool` (true while the server's list is unknown). */
  allows(tool: string): boolean {
    return !this.visibleTools || this.visibleTools.has(tool);
  }

  advertises(tool: string): boolean {
    return this.visibleTools?.has(tool) === true;
  }

  private guestCalls = { active: 0, waiting: [] as (() => void)[] };
  private suggestionCalls = { active: 0, waiting: [] as (() => void)[] };

  /**
   * Route the player commands and native-playback events to a browser player
   * (the daemon has no speaker to drive for a web client).
   */
  setPlayback(backend: PlaybackBackend | null): void {
    this.playback = backend;
  }

  /** Ask the daemon where this browser's session stands (null: it has ended). */
  probeSession(): Promise<WebSession | null> {
    return fetchSession(this.base, this.fetchImpl).then(session => {
      if (session) this.saveWindowPort = session.saveWindowPort ?? null;
      return session;
    });
  }

  /** The port of the server's save window (see save-window.ts); null: it has none. */
  saveWindowPort: number | null = null;

  /** Tell the server what an open save window is to save; neither: the songs could not be loaded. */
  async nameSaveWindow(ticket: string, what: { trackId?: string; zip?: ZipRequest }, safari = false): Promise<void> {
    const format = safari ? { format: "safari" } : {};
    const body = JSON.stringify({ ticket, ...(what.trackId ? { trackId: what.trackId, ...format } : what.zip ? { zip: zipBody(what.zip, safari) } : {}) });
    const response = await this.fetchImpl(`${this.base}/v1/save-window`, {
      method: "POST", body, credentials: "same-origin", cache: "no-store",
      // The window already covers this page. Browsers take up to 64 KB this way.
      keepalive: body.length < 20_000,
      headers: { [CSRF_HEADER]: "1", "Content-Type": "application/json" },
    });
    if (response.status === 401) this.options.onUnauthorized?.();
    else if (await sharingClosed(response)) this.options.onSharingClosed?.();
  }

  /** Mint signed stream/download URLs for a track (`<audio src>` cannot send headers). */
  async signStream(
    trackId: string,
    /** `preload`: the song may never play, so nothing that costs money is asked for it. */
    options: { probe?: boolean; format?: string; preload?: boolean } = {},
    signal?: AbortSignal,
  ): Promise<{ url: string; downloadUrl?: string; expiresInSeconds: number; info?: { beatKey?: string; unverified?: UnverifiedUpload; transcoded: boolean; duration: number | null; mimeType: string | null }; probeError?: { status: number; code?: string } }> {
    const response = await this.fetchImpl(`${this.base}/v1/stream/sign`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1" },
      signal,
      body: JSON.stringify(options.probe ? { trackId, probe: true, ...(options.format ? { format: options.format } : {}), ...(options.preload ? { preload: true } : {}) } : { trackId }),
    });
    if (response.status === 401) this.options.onUnauthorized?.();
    if (!response.ok) {
      if (await sharingClosed(response)) {
        this.options.onSharingClosed?.();
        throw new WebCallError(SHARING_CLOSED_TEXT, SHARING_CLOSED, response.status);
      }
      const code = response.headers.get("x-burrata-error");
      const spotify = spotifyPlaybackMessage(code);
      if (this.guest && code && spotify) throw new WebCallError(spotify, code, response.status);
      const refusal = response.status === 403 ? "The host has not allowed you to play this song."
        : response.status === 503 ? "The host is busy. Try again in a moment." : null;
      throw new WebCallError(this.guest && refusal ? refusal : "Could not authorize audio for this track.", "FAILED", response.status);
    }
    const body = (await response.json()) as { url: string; downloadUrl?: string; expiresInSeconds: number; info?: { beatKey?: string; unverified?: UnverifiedUpload; transcoded: boolean; duration: number | null; mimeType: string | null }; probeError?: { status: number; code?: string } };
    return { ...body, url: `${this.base}${body.url}`, downloadUrl: body.downloadUrl && `${this.base}${body.downloadUrl}` };
  }

  /** Which of a guest's remembered songs the host would still let it hear. */
  async visibleRecords(trackIds: string[]): Promise<{ visible: string[]; tracks: Track[] }> {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 15_000);
    try {
      const response = await this.fetchImpl(`${this.base}/v1/web/records/visible`, {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1" },
        signal: controller.signal,
        body: JSON.stringify({ trackIds }),
      });
      if (response.status === 401) this.options.onUnauthorized?.();
      if (!response.ok) {
        if (await sharingClosed(response)) {
          this.options.onSharingClosed?.();
          throw new WebCallError(SHARING_CLOSED_TEXT, SHARING_CLOSED, response.status);
        }
        throw new WebCallError("Could not load your history and likes.", "FAILED", response.status);
      }
      return (await response.json()) as { visible: string[]; tracks: Track[] };
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * Have the server make the file behind a signed download link ready (converted if needed).
   * Rejects with a sentence to show. Aborting stops the work on the server.
   */
  async prepareDownload(downloadUrl: string, signal?: AbortSignal): Promise<void> {
    const response = await this.fetchImpl(`${downloadUrl}${downloadUrl.includes("?") ? "&" : "?"}prepare=1`, {
      credentials: "same-origin", cache: "no-store", signal,
    });
    if (!/json/.test(response.headers.get("content-type") ?? "")) {
      // A server from before this step sends the file at once.
      await response.body?.cancel();
      if (response.ok) return;
    }
    // A long preparation starts its answer early, so only the JSON tells whether it worked.
    const answer = (await response.json().catch(() => null)) as { ok?: boolean; error?: { code?: string } } | null;
    signal?.throwIfAborted();
    if (response.ok && answer?.ok === true) return;
    const code = answer?.error?.code ?? "FAILED";
    if (code === SHARING_CLOSED) this.options.onSharingClosed?.();
    const failure = new WebCallError(PREPARE_FAILURES[code] ?? "The song could not be prepared for download.", code, response.status);
    failure.name = "";
    throw failure;
  }

  /**
   * Have the server put the songs into one zip file; resolves with the link of the finished file.
   * Rejects with a sentence to show. Aborting stops the work on the server.
   */
  async makeZip(
    request: ZipRequest, onProgress: (done: number) => void, signal: AbortSignal, safari = false,
  ): Promise<{ downloadUrl: string; total: number; failed: number; size: number }> {
    const body = JSON.stringify(zipBody(request, safari));
    // Not aborted on the way: the server's answer names the work there is to stop.
    let progress = await this.zipCall("POST", "", undefined, body);
    const path = `/${encodeURIComponent(progress.id)}`;
    try {
      let reached = Date.now();
      while (progress.state === "running") {
        await pause(ZIP_POLL_MS, signal);
        try {
          progress = await this.zipCall("GET", path, signal);
          reached = Date.now();
        } catch (failure) {
          // A phone that wakes up has no network for a moment.
          if ((failure as { code?: string }).code !== "UNREACHABLE" || Date.now() - reached > ZIP_UNREACHABLE_MS) throw failure;
          continue;
        }
        onProgress(progress.done);
      }
      signal.throwIfAborted();
      if (progress.state !== "ready" || !progress.downloadUrl) throw zipFailure(progress.error, 200);
      return { downloadUrl: `${this.base}${progress.downloadUrl}`, total: progress.total, failed: progress.failed, size: progress.size ?? 0 };
    } catch (failure) {
      if (signal.aborted) void this.zipCall("DELETE", path).catch(() => undefined);
      throw failure;
    }
  }

  private async zipCall(method: string, path: string, signal?: AbortSignal, body?: string): Promise<ZipProgress> {
    const response = await this.fetchImpl(`${this.base}/v1/zip${path}`, {
      method, body, signal, credentials: "same-origin", cache: "no-store",
      // The page may be closing.
      keepalive: method === "DELETE",
      headers: { [CSRF_HEADER]: "1", ...(body ? { "Content-Type": "application/json" } : {}) },
    });
    if (response.status === 401) this.options.onUnauthorized?.();
    const answer = (await response.json().catch(() => null)) as ZipProgress | null;
    if (response.ok && answer) return answer;
    if (answer?.error?.code === SHARING_CLOSED) this.options.onSharingClosed?.();
    throw zipFailure(answer?.error, response.status);
  }

  /** A signed artwork URL for OS media controls, which cannot send the cookie. */
  async signArtwork(key: string): Promise<string | null> {
    if (/^(data:|blob:|https:)/.test(key)) return key;
    const response = await this.fetchImpl(`${this.base}/v1/assets/artwork/sign`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1" },
      body: JSON.stringify({ keys: [key] }),
    });
    if (!response.ok) return null;
    const body = (await response.json()) as { urls?: Record<string, string> };
    const url = body.urls?.[key];
    return url ? `${new URL(this.base || location.origin).origin}${url}` : null;
  }

  /** Call a registry tool directly (no UI command mapping). */
  async callTool<T>(tool: string, args: Record<string, unknown> = {}, keepalive = false, signal?: AbortSignal): Promise<T> {
    return this.invoke<T>(tool, args, keepalive, signal);
  }

  capabilities(): TransportCapabilities {
    return {
      tauri: false,
      webPlayback: this.playback !== null,
      browserAudio: this.playback !== null && !this.playback.usesDaemonPlayback,
      fileDialogs: false,
      fileDrop: false,
      assetUrls: true,
      uiBridge: false,
      web: true,
      guest: this.guest,
      embedded: this.embedded,
      hostPlaybackEngine: this.hostPlaybackEngine,
    };
  }

  supports(command: string): boolean {
    return supportsOnWeb(command) || Boolean(this.guest && this.guestPersonal?.handles(command)) || (this.embedded && EMBEDDED_ONLY_COMMANDS.has(command));
  }

  async call<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
    if (command === "open_external_url") {
      // Opened by the browser itself, never by the server. Only web links.
      const url = String(args.url ?? "");
      if (!/^https?:\/\//i.test(url)) throw new WebCallError("Only http and https links can be opened.", "INVALID_ARGUMENT");
      (this.options.openWindow ?? ((target: string) => window.open(target, "_blank", "noopener,noreferrer")))(url);
      return undefined as T;
    }
    if (this.embedded) {
      const own = await this.callAsEmbeddedOwner(command, args);
      if (own.handled) return own.value as T;
    }
    if (this.guest && this.guestPersonal?.handles(command, args)) return this.guestPersonal.run(command, args) as T;
    if (this.guest && this.guestCollections) {
      if (command === "list_collections") {
        const host = this.allows("list_collections") ? await this.invoke<Collection[]>("list_collections", {}).catch(() => [] as Collection[]) : [];
        return [...(Array.isArray(host) ? host : []), ...(await this.guestCollections.list())] as T;
      }
      const mine = await this.guestCollections.handle(command, args);
      if (mine.handled) return mine.value as T;
    }
    const local = await this.callInBrowser(command, args);
    if (local.handled) return local.value as T;
    if (this.playback) {
      if (command === "playback_command") {
        let playback = args.command as NativeCommand;
        if (!this.playback.usesDaemonPlayback && playback.action === "play" && playback.fromView?.view === "artistLibrary") {
          const { fromView, ...localPlayback } = playback;
          const signal = args.signal as AbortSignal | undefined;
          signal?.throwIfAborted();
          let drop: (() => void) | undefined;
          const dropped = new Promise<never>((_, reject) => {
            drop = () => reject(signal!.reason);
            signal?.addEventListener("abort", drop, { once: true });
          });
          try {
            const resolved = await withDeadline(Promise.race([this.invoke<{ tracks: Track[]; index: number }>("playback_command", {
              command: { action: "resolve_artist_library", fromView },
            }), dropped]), PLAY_LOOKUP_TIMEOUT_MS, "Playback startup timed out");
            // A later Pause, Stop or Play owns the player now.
            signal?.throwIfAborted();
            playback = { ...localPlayback, ...resolved };
          } finally { signal?.removeEventListener("abort", drop!); }
        }
        return (await this.playback.command(playback)) as T;
      }
      if (command === "get_playback_snapshot") return this.playback.snapshot() as T;
      if (command === "get_live_playback_estimates" && !this.playback.usesDaemonPlayback) return null as T;
    }
    if (this.playback?.usesDaemonPlayback && args.visibleTrack) {
      args = { ...args, visibleTrack: undefined };
    }
    const mapping = toolFor(command);
    // Diagnostic seam for browser qualification runs: reports every command and whether the web client supports it.
    (globalThis as { __burrataCallLog?: (command: string, supported: boolean) => void }).__burrataCallLog?.(command, supportsOnWeb(command));
    if (!mapping && Object.prototype.hasOwnProperty.call(WEB_EMPTY_RESULTS, command)) {
      return structuredClone(WEB_EMPTY_RESULTS[command]) as T;
    }
    // A shared tool the desktop reaches through `call_shared_tool` is called by its own name, arguments unchanged.
    if (!mapping && SHARED_ONLY_TOOLS.has(command)) {
      return (await this.invoke<unknown>(command, withoutNulls(args))) as T;
    }
    if (!mapping) {
      throw new WebCallError(
        `${command} is only available in the Burrata desktop app.`,
        "UNSUPPORTED_ON_WEB",
      );
    }
    const result = await this.invoke<unknown>(mapping.tool, withoutNulls(mapping.args ? mapping.args(args) : args));
    return (mapping.result ? mapping.result(result) : result) as T;
  }

  /** The tool's own two-step: a dry run returns a one-time token the real call must echo. */
  private async twoStep<T>(tool: string, args: Record<string, unknown>): Promise<T> {
    const plan = await this.invoke<{ planned?: { confirmationToken?: string } }>(tool, { ...args, dryRun: true });
    const confirmationToken = plan?.planned?.confirmationToken;
    if (!confirmationToken) throw new WebCallError(`${tool} did not offer a confirmation`, "FAILED");
    return this.invoke<T>(tool, { ...args, confirmationToken });
  }

  /**
   * The local-only commands of the desktop app, for the app's own embedded session only. The daemon checks the caller
   * is the embedded owner on its loopback listener; this is only the page's side of the same flow.
   */
  private async callAsEmbeddedOwner(command: string, args: Record<string, unknown>): Promise<{ handled: boolean; value?: unknown }> {
    switch (command) {
      case "inspect_backup": {
        // The desktop opens a native dialog; here the document picker copies the file into app storage first.
        const path = await pickAndroidBackupFile();
        if (!path) return { handled: true, value: null };
        return { handled: true, value: await this.invoke("inspect_backup", { path }) };
      }
      case "restore_backup": {
        const { options, previewId } = args as { options?: Record<string, unknown>; previewId?: unknown };
        const restore = { previewId, ...(options ?? {}) };
        return { handled: true, value: await this.twoStep("restore_backup", restore) };
      }
      case "reset_application_settings":
        return { handled: true, value: await this.twoStep("reset_application_settings", {}) };
      case "clear_playback_history":
        // The server's own two-step: a dry run reports the count and issues a one-time token. The page already asked the person to confirm.
        return { handled: true, value: await this.twoStep("clear_playback_history", {}) };
      default:
        return { handled: false };
    }
  }

  /**
   * Commands whose desktop behaviour is a file dialog or a local file: the
   * browser downloads the document, and a settings save sends only what changed.
   */
  private async callInBrowser(command: string, args: Record<string, unknown>): Promise<{ handled: boolean; value?: unknown }> {
    switch (command) {
      case "cache_artwork":
        // There is no artwork folder in a page: the URL itself is the key `assetUrl` loads.
        return { handled: true, value: String(args.url ?? "") };
      case "cache_asset_artwork": {
        // A page has no artwork folder: the daemon serves a local file's embedded art (or a folder image beside a granted-folder
        // file) under the key `asset:<id>:<hash>`. Probe it once so a track without art answers null, not a broken image.
        const assetId = String(args.assetId ?? "");
        if (!assetId) return { handled: true, value: null };
        const asset = await this.call<{ id?: string; hash?: string } | null>("get_asset_by_id", { assetId });
        if (!asset?.hash) return { handled: true, value: null };
        const key = `asset:${assetId}:${asset.hash}`;
        const response = await this.fetchImpl(this.assetUrl(key), { credentials: "same-origin" });
        await response.body?.cancel?.().catch(() => undefined);
        if (response.ok) return { handled: true, value: key };
        if (response.status === 404 || response.status === 410) return { handled: true, value: null };
        throw new Error("Artwork lookup failed");
      }
      case "export_current_track_lyrics_text": {
        const text = String(args.text ?? "");
        if (!text.trim() || text.length > 131072 || text.includes("\0")) throw new WebCallError("Lyrics text is empty or too large", "INVALID_ARGUMENT");
        const saved = await this.saveDownload("lyrics.txt", text);
        return { handled: true, value: { cancelled: saved === null } };
      }
      case "export_playback_diagnostics": {
        const report = await this.invoke<Record<string, unknown> & { status?: { eventCount?: number; nativeEventCount?: number } }>("get_playback_diagnostics_report", {});
        const observations = args.testerObservations;
        const saved = await this.saveDownload("burrata-playback-diagnostics.json", JSON.stringify(observations ? { ...report, testerObservations: observations } : report, null, 2));
        return { handled: true, value: { cancelled: saved === null, eventCount: (report.status?.eventCount ?? 0) + (report.status?.nativeEventCount ?? 0) } };
      }
      case "export_portable_playlist": {
        const rendered = await this.invoke<{ fileName?: string; text: string }>("render_portable_playlist_export", withoutNulls({ collectionId: args.collectionId, options: args.options }));
        const fileName = rendered.fileName || "playlist.m3u8";
        return { handled: true, value: await this.saveDownload(fileName, rendered.text) };
      }
      case "save_settings": {
        const next = (args.settings ?? {}) as Record<string, unknown>;
        const current = await this.invoke<Record<string, unknown>>("get_settings", {});
        const changed = Object.fromEntries(Object.entries(next).filter(([key, value]) => JSON.stringify(current[key]) !== JSON.stringify(value)));
        if (Object.keys(changed).length) await this.invoke("update_settings", { settings: changed });
        return { handled: true, value: undefined };
      }
      default:
        return { handled: false };
    }
  }

  /** Resolves to the saved file's name, or `null` when the person cancelled. */
  private async saveDownload(fileName: string, text: string): Promise<string | null> {
    if (!this.options.download) return saveTextFile(fileName, text);
    const saved = await this.options.download(fileName, text);
    return typeof saved === "string" || saved === null ? saved : fileName;
  }

  private lastVersionMessage = "";

  private reportVersion(response: Response): void {
    const check = checkResponse(response);
    if (check.level === "ok" || check.message === this.lastVersionMessage) return;
    this.lastVersionMessage = check.message;
    this.options.onVersion?.(check);
  }

  private async invoke<T>(tool: string, args: Record<string, unknown>, keepalive = false, signal?: AbortSignal): Promise<T> {
    const scope = this.partyScope?.signal;
    if (scope && !tool.startsWith("party_") && tool !== "get_party_state") {
      // Older browsers lack AbortSignal.any. Keep the caller's cancellation
      // and discard the result below if its grant expired in the meantime.
      signal = signal && AbortSignal.any ? AbortSignal.any([scope, signal]) : signal ?? scope;
    }
    if (!this.allows(tool)) {
      throw new WebCallError(
        "This device is not allowed to change that on the server. Make the change on the server itself.",
        "NOT_ALLOWED_FOR_THIS_DEVICE",
      );
    }
    if (this.guest && refusedLocally(tool, args, this.guestSwitches)) {
      throw new WebCallError(notSharedMessage(tool), "TOKEN_SCOPE_DENIED", 403);
    }
    const noArtist = this.guest && this.guestSwitches ? missingArtist(tool, args) : null;
    if (noArtist) throw new WebCallError(noArtist, "INVALID_ARGUMENT", 400);
    try {
      const answer = await (this.guest && !keepalive ? this.guestCall(tool, () => this.send<T>(tool, args, {}, false, signal)) : this.send<T>(tool, args, {}, keepalive, signal));
      if (scope?.aborted) throw scope.reason ?? new DOMException("Aborted", "AbortError");
      return answer;
    } catch (failure) {
      const confirm = this.options.confirmDeletion;
      if (!confirm || !(failure instanceof WebCallError) || failure.code !== "CONFIRMATION_REQUIRED") throw failure;
      // A remote owner session deletes in two steps: preview, ask, then repeat with the server's one-time token.
      const preview = await this.send<{ requiresConfirmation?: boolean; confirmationToken?: string; preview?: unknown }>(
        tool, args, { dryRun: true });
      if (!preview?.requiresConfirmation || !preview.confirmationToken) throw failure;
      const request: DeletionConfirmation = { tool, args, preview: preview.preview };
      if (tool === "remove_playlist_entries" || tool === "remove_from_collection") {
        if (args.undoGuestRemoval === true) request.undoGuestRemoval = true;
        const playlists = await this.call<Collection[]>("list_collections");
        request.playlistName = playlists.find(item => item.id === (args.playlistId ?? args.collectionId))?.name;
        const planned = (preview.preview as { planned?: { removed?: unknown[] } } | null)?.planned;
        const songs = planned?.removed ?? args.entries ?? args.trackIds;
        if (Array.isArray(songs)) request.songCount = songs.length;
      }
      if (!(await confirm(request))) throw new WebCallError("Nothing was deleted.", "CANCELLED");
      return this.send<T>(tool, args, { confirmationToken: preview.confirmationToken });
    }
  }

  /**
   * The server limits each guest's calls (a search alone asks eight sources at once): keep a few in
   * flight, and ask again after a short wait when one is turned away, which the server did not run.
   */
  private async guestCall<T>(tool: string, work: () => Promise<T>): Promise<T> {
    const suggesting = tool === "catalog_artist_suggestions";
    const slots = suggesting ? this.suggestionCalls : this.guestCalls;
    for (let attempt = 0; ; attempt++) {
      if (slots.active < GUEST_CALL_SLOTS) slots.active++;
      else await new Promise<void>((resolve) => slots.waiting.push(resolve));
      try {
        return await work();
      } catch (failure) {
        if (suggesting || !(failure instanceof WebCallError && failure.code === "RATE_LIMITED") || attempt >= GUEST_RETRY_DELAYS_MS.length) throw failure;
      } finally {
        const next = slots.waiting.shift();
        if (next) next();
        else slots.active--;
      }
      await new Promise((resolve) => setTimeout(resolve, GUEST_RETRY_DELAYS_MS[attempt]));
    }
  }

  private async send<T>(tool: string, args: Record<string, unknown>, extra: Record<string, unknown>, keepalive = false, signal?: AbortSignal): Promise<T> {
    const response = await this.fetchImpl(`${this.base}/v1/call`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1", [CLIENT_HEADER]: clientHeaderValue() },
      keepalive,
      signal,
      body: JSON.stringify({ name: tool, arguments: args, ...extra }),
    });
    if (response.status === 401) this.options.onUnauthorized?.();
    this.reportVersion(response);
    let body: Envelope | null = null;
    try {
      body = (await response.json()) as Envelope;
    } catch {
      /* non-JSON error page */
    }
    if (!response.ok || !body || body.isError) {
      const error = body?.structuredContent?.error ?? body?.error;
      if (error?.code === SHARING_CLOSED) {
        this.options.onSharingClosed?.();
        throw new WebCallError(SHARING_CLOSED_TEXT, SHARING_CLOSED, response.status);
      }
      if (this.guest && error?.code === "TOKEN_SCOPE_DENIED") {
        throw new WebCallError(notSharedMessage(tool), "TOKEN_SCOPE_DENIED", response.status);
      }
      throw new WebCallError(
        error?.message ?? `The Burrata server answered HTTP ${response.status}.`,
        error?.code ?? "FAILED",
        response.status,
      );
    }
    return body.structuredContent?.result as T;
  }

  /**
   * All subscriptions share one event stream (a browser allows only ~6
   * connections per host; one stream per name starved every other request).
   * The stream is re-opened with the union of names, in the same tick as the
   * subscriptions that changed it, resuming from the last seen sequence.
   */
  async listen<T>(event: string, handler: TransportHandler<T>): Promise<() => void> {
    if (this.playback && (event === "native-playback-state" || event === "native-playback-position")) {
      return this.playback.on(event, (payload) => (handler as TransportHandler<unknown>)({ event, id: 0, payload }));
    }
    return this.listenServer(event, handler);
  }

  /**
   * Subscribe to the daemon's own event stream, never to the browser player
   * (the daemon-speaker remote control listens to the server's playback this way).
   */
  async listenServer<T>(event: string, handler: TransportHandler<T>): Promise<() => void> {
    if (!this.sourceImpl) throw new Error("This browser cannot receive Burrata events.");
    const wrapper = handler as TransportHandler<unknown>;
    let subscribers = this.subscribers.get(event);
    if (!subscribers) this.subscribers.set(event, (subscribers = new Set()));
    subscribers.add(wrapper);
    this.scheduleStream();
    return () => {
      const set = this.subscribers.get(event);
      set?.delete(wrapper);
      if (set && set.size === 0) this.subscribers.delete(event);
      this.scheduleStream();
    };
  }

  private scheduleStream(): void {
    if (this.streamTimer) return;
    this.streamTimer = setTimeout(() => {
      this.streamTimer = null;
      this.syncStream();
    }, 0);
  }

  private syncStream(): void {
    const names = [...this.subscribers.keys()].sort().join(",");
    if (names === this.streamNames && (this.source || !names)) return;
    this.closeStream();
    this.streamNames = names;
    if (names) this.openStream();
  }

  /** The page shows "server not reachable" from these (see server-reachability). */
  private announceReachability(reachable: boolean): void {
    if (typeof window !== "undefined") window.dispatchEvent(new CustomEvent("burrata:server-reachability", { detail: { reachable } }));
  }

  private closeStream(): void {
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    this.reconnectTimer = null;
    this.source?.close();
    this.source = null;
  }

  private openStream(): void {
    const Source = this.sourceImpl!;
    const query = new URLSearchParams({ names: this.streamNames });
    // EventSource resends Last-Event-ID itself on its own reconnects; a stream
    // we re-open after a hard close or a change of names resumes with `since`.
    if (this.lastSeq !== null) query.set("since", String(this.lastSeq));
    const current = new Source(`${this.base}/v1/events?${query}`, { withCredentials: true });
    this.source = current;
    current.onmessage = (message: MessageEvent<string>) => {
      let parsed: { seq?: number; name?: string; payload?: unknown };
      try {
        parsed = JSON.parse(message.data);
      } catch {
        return;
      }
      if (parsed.name === "lagged") {
        // Events were dropped for a slow reader: the UI must refetch.
        for (const name of this.subscribers.keys()) this.options.onLagged?.(name);
        return;
      }
      if (typeof parsed.seq === "number") this.lastSeq = parsed.seq;
      const name = parsed.name;
      if (!name) return;
      for (const subscriber of [...(this.subscribers.get(name) ?? [])]) {
        subscriber({ event: name, id: parsed.seq ?? 0, payload: parsed.payload });
      }
    };
    current.onopen = () => this.announceReachability(true);
    current.onerror = () => {
      this.announceReachability(false);
      // CLOSED means the browser gave up (for example a 401); CONNECTING
      // means it is retrying with Last-Event-ID on its own.
      if (current.readyState === 2 && this.source === current) {
        current.close();
        this.source = null;
        this.reconnectTimer = setTimeout(() => {
          this.reconnectTimer = null;
          if (this.subscribers.size) this.openStream();
        }, this.options.reconnectDelayMs ?? 2000);
      }
    };
  }

  /**
   * A URL an `<img>` can load. Data and blob URLs pass through, as do remote
   * https artwork URLs (the page CSP allows them); anything else is treated
   * as an artwork cache key and served by the daemon's read-scoped
   * `/v1/assets/artwork` route, which only ever reads the artwork cache.
   */
  assetUrl(keyOrUrl: string): string {
    if (/^(data:|blob:|https:)/.test(keyOrUrl)) return keyOrUrl;
    // A library track's own cover, authorized like playing that track (works for scoped guests).
    if (keyOrUrl.startsWith("track-artwork:")) return `${this.base}/v1/assets/artwork/track?track=${encodeURIComponent(keyOrUrl.slice("track-artwork:".length))}`;
    return `${this.base}/v1/assets/artwork?key=${encodeURIComponent(keyOrUrl)}`;
  }
}

/** The browser session as the daemon reports it. */
export interface WebSession {
  role: "owner" | "guest";
  /** The host's own id, under which a guest's browser keeps its records (older servers do not send it). */
  hostId?: string;
  name: string;
  tier: string;
  remoteManage: boolean;
  /** Joined through a party link (item 73c): the app controls party playback. */
  party?: boolean;
  displayName?: string | null;
  /** The app's own embedded session (see `HttpTransportOptions.embedded`). */
  embedded?: boolean;
  /** The port of the save window for iOS home-screen apps, for guests of the plain-HTTP listener. */
  saveWindowPort?: number | null;
}

export interface WebStatus {
  ui: boolean;
  guestOpen: boolean;
  guestEntryOpen?: boolean;
  guestEntryRequiresCode?: boolean;
  /** True on the plain-HTTP LAN guest listener, whose front page is always the guest entry. */
  lanGuest?: boolean;
  secure: boolean;
  /** A party is on (public: a guest whose session stopped asks whether it ended). */
  party?: boolean;
}


export const SHARING_CLOSED = "GUEST_SHARING_CLOSED";
export const SHARING_CLOSED_TEXT = "Sharing is closed right now";
export const SHARING_RETRY_MS = 10_000;

/** The daemon's answer to a guest whose host closed sharing: unlike 401, the access itself has not ended. */
const PREPARE_FAILURES: Record<string, string> = {
  BUSY: "The server is busy with other downloads.",
  LOOKUP_TIMEOUT: "Finding this song is taking longer than usual.",
  RATE_LIMITED: "Too many requests in a short time. Wait a moment.",
  TOO_LARGE: "This song is too large to prepare for download.",
  LIVE_SOURCE: "A live station cannot be downloaded.",
  SOURCE_UNAVAILABLE: "No source was found for this song.",
  TOKEN_SCOPE_DENIED: "The host does not allow downloading this song.",
  [SHARING_CLOSED]: SHARING_CLOSED_TEXT,
};

/** The server's sentences about zip files are written for the page. */
function zipFailure(error: { code?: string; message?: string } | undefined, status: number): WebCallError {
  const code = error?.code ?? "FAILED";
  const words = code === SHARING_CLOSED ? SHARING_CLOSED_TEXT : code === "UNAUTHORIZED" ? undefined : error?.message;
  const failure = new WebCallError(words ?? "The zip file could not be made.", code, status);
  failure.name = "";
  return failure;
}

function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const stop = () => { clearTimeout(timer); reject(signal.reason); };
    const timer = setTimeout(() => { signal.removeEventListener("abort", stop); resolve(); }, ms);
    if (signal.aborted) stop();
    else signal.addEventListener("abort", stop, { once: true });
  });
}

async function sharingClosed(response: Response): Promise<boolean> {
  if (response.status !== 403) return false;
  const body = (await response.clone().json().catch(() => null)) as { error?: { code?: string } } | null;
  return body?.error?.code === SHARING_CLOSED;
}
export async function fetchSession(base = "", fetchImpl: typeof fetch = reachableFetch()): Promise<WebSession | null> {
  const response = await fetchImpl(`${base}/v1/web/session`, { credentials: "same-origin" });
  // Only a definitive 401 allows a saved party name to trigger automatic pairing.
  if (response.status === 401) return null;
  if (await sharingClosed(response)) throw new WebCallError(SHARING_CLOSED_TEXT, SHARING_CLOSED, response.status);
  if (!response.ok) throw new Error("Session check failed");
  const session = (await response.json()) as WebSession | null;
  if (session?.role !== "owner" && session?.role !== "guest") throw new Error("Invalid session");
  return session;
}

export async function fetchStatus(base = "", fetchImpl: typeof fetch = reachableFetch()): Promise<WebStatus> {
  const response = await fetchImpl(`${base}/v1/web/status`, { credentials: "same-origin" });
  return (await response.json()) as WebStatus;
}

/** Redeem a pairing/guest code (or join as a guest when the network is open). */
export async function pairBrowser(
  input: { code?: string; guest?: boolean; guest_entry?: boolean; name?: string; client?: string },
  base = "",
  fetchImpl: typeof fetch = reachableFetch(),
): Promise<WebSession> {
  const response = await fetchImpl(`${base}/v1/web/pair`, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1" },
    body: JSON.stringify(input),
  });
  const body = await response.json().catch(() => null);
  if (!response.ok) {
    throw new WebCallError(body?.error?.message ?? "Pairing failed.", body?.error?.code ?? "FAILED", response.status);
  }
  return body as WebSession;
}

export async function logoutBrowser(base = "", fetchImpl: typeof fetch = reachableFetch()): Promise<void> {
  await fetchImpl(`${base}/v1/web/logout`, {
    method: "POST",
    credentials: "same-origin",
    headers: { [CSRF_HEADER]: "1" },
  });
}
