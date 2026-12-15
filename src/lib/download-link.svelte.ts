import { call } from "./api";
import type { RemoteStatus } from "./remote-server";
import type { Track } from "./types";
import { operationPhase, type ServerPhase } from "./server-download-phase";

type Recording = Pick<Track, "artist" | "title" | "album" | "durationSeconds" | "isrc" | "version"> & { recordingId?: string };
type Row = {
  recording: Recording;
  job?: { state: string; progress: number };
  importStatus?: string;
  importDone?: boolean;
  importPartial?: number | null;
  jellyfin?: string;
  reasonCode?: "noSource" | "timeout" | "soulseekDown" | "invalidDirectory" | null;
};
export type AlbumImport = { ready: number; waiting: number; total: number; decisionNeeded: boolean } | null;
export type LinkedOperation = {
  albumImport?: AlbumImport;
  operationId: string; name: string; state: string; tracks: Row[];
  counts: { requested: number; completed: number };
};
export type Destination = "device" | "server";
const preference = "burrata.linkedDownloadDestination";
export function preferredDestination(): Destination {
  try { return localStorage.getItem(preference) === "server" ? "server" : "device"; }
  catch { return "device"; }
}
export const DOWNLOAD_SOURCES = [
  { id: "best", label: "Best available" }, { id: "slskd", label: "Soulseek" }, { id: "youtube", label: "YouTube" },
  { id: "bandcamp", label: "Bandcamp" }, { id: "soundcloud", label: "SoundCloud" }, { id: "monochrome", label: "Monochrome" },
] as const;
export type DownloadSourceChoice = (typeof DOWNLOAD_SOURCES)[number]["id"];
const sourcePreference = "burrata.linkedDownloadSource";
export function preferredSource(): DownloadSourceChoice {
  try {
    const value = localStorage.getItem(sourcePreference);
    return DOWNLOAD_SOURCES.some(source => source.id === value) ? value as DownloadSourceChoice : "best";
  } catch { return "best"; }
}
export function rememberSource(value: DownloadSourceChoice) {
  try { localStorage.setItem(sourcePreference, value); } catch { /* session without storage */ }
}
export function rememberDestination(value: Destination) {
  try { localStorage.setItem(preference, value); } catch { /* session without storage */ }
}
const norm = (value?: string | null) => value?.normalize("NFKC").trim().toLowerCase().replace(/\s+/g, " ") ?? "";
function mbid(track: Recording & { provenance?: unknown }) {
  const p = track.provenance as { recordingId?: string } | undefined;
  return norm(track.recordingId ?? p?.recordingId);
}
const isrc = (t: Recording) => norm(t.isrc).replace(/[- ]/g, "");
function score(a: Recording, b: Recording) {
  if (mbid(a) && mbid(b)) return mbid(a) === mbid(b) ? 3 : 0;
  if (isrc(a) && isrc(b)) return isrc(a) === isrc(b) ? 2 : 0;
  if (a.durationSeconds && b.durationSeconds && Math.abs(a.durationSeconds - b.durationSeconds) > 3) return 0;
  if (a.album && b.album && norm(a.album) !== norm(b.album)) return 0;
  return norm(a.artist) && norm(a.artist) === norm(b.artist) && norm(a.title) === norm(b.title)
    && norm(a.version) === norm(b.version) ? 1 : 0;
}

export function locateRecording(recording: Recording, tracks: Track[]) {
  const ranked = tracks.filter(t => t.provider === "jellyfin").map(track => ({ track, rank: score(recording, track) }));
  const best = Math.max(0, ...ranked.map(t => t.rank));
  const matches = ranked.filter(t => t.rank === best);
  return best && matches.length === 1 ? matches[0].track : undefined;
}

export function linkedPhase(op: LinkedOperation, located: number): ServerPhase {
  if (op.tracks.some(t => t.importStatus === "failed")) return "failed";
  if (op.state !== "completed") return operationPhase(op, []);
  const verified = op.tracks.length === op.counts.requested
    && op.tracks.every(t => t.importDone && t.jellyfin === "verified");
  return op.counts.requested > 0 && (verified || located === op.counts.requested) ? "available" : "importing";
}

export type StepState = "done" | "current" | "todo" | "failed";
const STEP_LABELS = ["Searching", "Downloading", "Adding to library", "In Jellyfin"] as const;
/** The four steps of a server download and where this one is. */
export function linkedSteps(phase: ServerPhase): { label: string; state: StepState }[] {
  const index = ({ matching: 0, queued: 1, downloading: 1, downloaded: 2, importing: 2, partial: 1, available: 4, failed: -1, cancelled: -1 } as Record<ServerPhase, number>)[phase];
  return STEP_LABELS.map((label, i) => ({
    label,
    state: index < 0 ? (phase === "failed" && i === 0 ? "failed" : "todo")
      : i < index ? "done" : i === index ? "current" : "todo",
  }));
}

export function linkCall<T>(action: string, args: Record<string, unknown> = {}) {
  return call<T>("remote_download", { action, args });
}

class DownloadLink {
  profile = $state.raw<RemoteStatus>({ paired: false, enabled: false });
  operations = $state.raw<LinkedOperation[]>([]);
  located = $state.raw(new Map<string, Track>());
  error = $state("");
  scanNote = $state("");
  private nextScan = 0;
  private scanDelay = 60000;
  private pendingKey = "";
  private loading = false;
  private timer?: ReturnType<typeof setTimeout>;
  private generation = 0;

  set(profile: RemoteStatus) {
    this.generation++;
    this.profile = profile;
    this.operations = [];
    this.located = new Map();
    this.error = this.scanNote = "";
    this.pendingKey = "";
    this.nextScan = 0;
    clearTimeout(this.timer);
    if (profile.paired) void this.refresh();
  }

  start() {
    const generation = this.generation;
    void linkCall<RemoteStatus>("status").then(profile => {
      if (generation === this.generation) this.set(profile);
    }).catch(() => {});
    return () => this.set({ paired: false, enabled: false });
  }

  match(track: Track) {
    if (!this.located.size || track.provider === "jellyfin") return;
    for (const op of this.operations) {
      for (const row of op.tracks) {
        const found = this.located.get(JSON.stringify(row.recording));
        if (found && score(row.recording, track)) return found;
      }
    }
  }

  async refresh() {
    if (!this.profile.paired || this.loading) return;
    const generation = this.generation;
    this.loading = true;
    clearTimeout(this.timer);
    try {
      const { items } = await linkCall<{ items: LinkedOperation[] }>("list");
      if (generation !== this.generation) return;
      this.operations = items;
      this.error = "";
      const pending = items.flatMap(op => op.tracks).filter(row => row.job?.state === "completed" &&
        row.importDone && row.importStatus !== "failed" && !this.located.has(JSON.stringify(row.recording)));
      if (!pending.length) {
        this.scanNote = "";
        return;
      }
      const key = JSON.stringify(pending.map(row => row.recording));
      if (key !== this.pendingKey) {
        this.pendingKey = key;
        this.scanDelay = 60000;
      }
      if (Date.now() < this.nextScan) return;
      // A scan notification only acknowledges the request. Recheck the desktop catalog.
      this.nextScan = Date.now() + this.scanDelay;
      this.scanDelay = Math.min(this.scanDelay * 2, 30 * 60000);
      try {
        await call("refresh_jellyfin");
        const found = new Map(this.located);
        for (const { recording } of pending) {
          if (generation !== this.generation) return;
          if (found.has(JSON.stringify(recording))) continue;
          const page = await call<{ tracks: Track[]; total: number }>("browse_jellyfin", { query: recording.title, offset: 0, limit: 100 });
          const match = page.total <= page.tracks.length && locateRecording(recording, page.tracks);
          if (match) found.set(JSON.stringify(recording), match);
        }
        if (generation !== this.generation) return;
        this.located = found;
        this.scanNote = pending.some(r => !found.has(JSON.stringify(r.recording))) ? "Waiting for Jellyfin to index the music. Check the library and scan settings if this persists." : "";
      } catch {
        if (generation === this.generation) this.scanNote = "Could not refresh Jellyfin. Check your desktop Jellyfin connection.";
      }
    } catch {
      if (generation === this.generation) this.error = "Cannot read server downloads. Check the connection or pair again.";
    } finally {
      this.loading = false;
      const active = this.operations.some(op => ["matching", "queued", "downloading"].includes(op.state) || op.tracks.some(t => t.job?.state === "completed" && !t.importDone));
      if (this.profile.paired) this.timer = setTimeout(() => void this.refresh(), active ? 4000 : 30000);
    }
  }
}
export const downloadLink = new DownloadLink();
