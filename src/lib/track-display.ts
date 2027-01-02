import { shortConcertDate } from "./live-concert-date";
import type { Track } from "./types";
import type { ArtistRef } from "./artist-types";
import { classicalWorkPlacement, movementLabel, placementComposer } from "./classical-works";

export const OPEN_CREDIT_ARTIST = Symbol("open credited artist");

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

export function isUpcomingYouTubeUpload(track: Track): boolean {
  return track.provider === "youtube" && object(track.provenance).youtubeUpcoming === true;
}

export function youtubeFeaturedArtist(track: Track): string | null {
  if (track.provider !== "youtube" || track.artist.trim()) return null;
  const provenance = object(track.provenance);
  if (provenance.available === false || object(provenance.manualFields).artist === true) return null;
  const channelId = provenance.uploaderChannelId;
  const channelName = provenance.channelName ?? provenance.uploaderChannelTitle;
  // Older playlist snapshots only carry the channel label. This is a search
  // hint even when the stable channel ID is present, never a recording credit.
  const isNpr = channelId == null
    ? typeof channelName === "string" && channelName.trim().toLowerCase() === "npr music"
    : channelId === "UC4eYXhJI4-7wSWc8UNRwD4A";
  if (!isNpr) return null;
  const name = /^(?<name>[^\p{Cc}]{1,120}?):\s+Tiny Desk(?: \(Home\))? Concert$/iu
    .exec(track.title.trim())?.groups?.name.trim();
  return name && /\p{L}/u.test(name) ? name : null;
}

const roleLabels: Record<string, string> = {
  composer: "Composer", orchestra: "Orchestra", conductor: "Conductor",
  instrument: "Instrumentalist", vocal: "Vocalist", performer: "Performer",
};

export function classicalTrackDisplay(track: Track) {
  if (track.provider === "local") {
    const placement = classicalWorkPlacement(track);
    return placement?.movement ? { workTitle: placement.title, movement: placement.movement, credits: [] } : null;
  }
  const provenance = object(track.provenance);
  if (track.provider !== "musicbrainz" &&
      !(track.provider === "catalog" && provenance.catalogProvider === "musicbrainz")) return null;
  const work = object(provenance.classicalWork);
  const relations = Array.isArray(provenance.recordingRelations) ? provenance.recordingRelations.slice(0, 64) : [];
  if (work.classical !== true && !relations.some(row =>
    ["composer", "conductor", "orchestra", "performing orchestra"].includes(String(object(row).type)))) return null;
  const text = (value: unknown) => typeof value === "string" ? value.trim().slice(0, 512) : "";
  const workTitle = text(work.title);
  const manual = object(provenance.manualFields);
  const movement = manual.title === true ? "" : text(work.movement);
  const credits: { name: string; artist: ArtistRef; role: string }[] = [];
  function addCredit(raw: unknown, role: string) {
    const credit = object(raw);
    const id = text(credit.id), name = text(credit.name);
    if (!name || !role || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id) ||
        credits.some(existing => existing.artist.id === id && existing.role === role)) return;
    credits.push({ name, artist: { provider: "musicbrainz", id }, role });
  }
  if (Array.isArray(work.composers)) {
    for (const composer of work.composers.slice(0, 16)) addCredit(composer, "Composer");
  }
  for (const role of ["composer", "orchestra", "instrument", "vocal", "performer", "conductor"]) {
    for (const row of relations) {
      const relation = object(row);
      if (relation.type === role || (role === "orchestra" && relation.type === "performing orchestra")) {
        addCredit(relation.artist, roleLabels[role]);
      }
    }
  }
  const catalog = object(provenance.catalog);
  const rawCredits = Array.isArray(provenance.artistCredits) ? provenance.artistCredits : catalog.artists;
  if (Array.isArray(rawCredits)) {
    for (const row of rawCredits.slice(0, 32)) {
      const credit = object(row);
      const artist = object(credit.artist ?? row);
      if (artist.provider === "musicbrainz" && !credits.some(existing => existing.artist.id === artist.id)) {
        addCredit({ id: artist.id, name: credit.name }, "Artist");
      }
    }
  }
  return movement || credits.length ? { workTitle, movement, credits } : null;
}

export interface ClassicalRowDisplay {
  /** Line 1: the work ("Cello Suite No. 1 in G Major, BWV 1007"). */
  work: string;
  /** Line 2, first: the movement with its number ("I. Prélude"). */
  movement: string;
  /** Shown apart from performers. */
  composer: string;
  performers: string[];
}

/**
 * Work-first row text for a recognised classical movement in general track
 * lists (Tracks, artist and search views). Returns null for unrecognised
 * tracks and for single-piece works, which keep their normal rendering.
 */
export function classicalRowDisplay(track: Track): ClassicalRowDisplay | null {
  const placement = classicalWorkPlacement(track);
  if (!placement) return null;
  const movement = movementLabel(placement.part, placement.movement);
  if (!movement || !placement.title) return null;
  return {
    work: placement.title,
    movement,
    composer: placement.composers[0] || placementComposer(placement)?.name || "",
    performers: placement.performers,
  };
}

function titleKey(value: string): string {
  return value.normalize("NFKC").toLowerCase().replace(/[^\p{L}\p{M}\p{N}]+/gu, " ").trim();
}

export function trackDisplayVersion(track: Track): string {
  const version = track.version?.trim() ?? "";
  const manual = (track.provenance as { manualFields?: { version?: boolean } } | null)?.manualFields;
  if (!version || manual?.version) return version;

  const titleSuffix = /\(([^()]*)\)$|\[([^\[\]]*)\]$|\s[-–—]\s(.+)$/.exec(track.title.trim());
  const suffix = titleSuffix?.[1] ?? titleSuffix?.[2] ?? titleSuffix?.[3];
  if (suffix && titleKey(suffix) === titleKey(version)) return "";
  if (track.provider !== "traxsource") return version;

  const clock = /(?:^|\s)\((\d{1,3}):(\d{2})\)$/.exec(version);
  const runtime = clock ? Number(clock[1]) * 60 + Number(clock[2]) : 0;
  const label = clock && runtime > 0 && Math.abs((track.durationSeconds ?? 0) - runtime) < 0.5
    ? version.slice(0, clock.index).trimEnd()
    : version;
  const repeatedTitle = /^(.*?)\s+\[([^\[\]]+)\]$/.exec(label);
  if (repeatedTitle && titleKey(repeatedTitle[1]) === titleKey(track.title.replace(/\s+\(remix\)$/i, ""))) {
    return repeatedTitle[2].trim();
  }
  return label;
}

export type ShortArtistCredit = { text: string; full: string; truncated: boolean; hidden: number };

/** Names in a comma/ampersand-separated credit string. */
export function artistCreditNames(artist: string): string[] {
  return artist.split(/\s*(?:,|&)\s*/u).map(name => name.trim()).filter(Boolean);
}

/**
 * Long credit lists show the first two names plus "+N more" when more than
 * three names are credited. `full` keeps the original string for tooltips.
 */
export function shortArtistCredit(artist: string | null | undefined): ShortArtistCredit {
  const full = (artist ?? "").trim();
  const names = artistCreditNames(full);
  if (names.length <= 3) return { text: full, full, truncated: false, hidden: 0 };
  const hidden = names.length - 2;
  return { text: `${names[0]}, ${names[1]} +${hidden} more`, full, truncated: true, hidden };
}

/**
 * Album name for display, or null when the value is missing or a tagger or
 * server placeholder such as "[Unknown Album]", "Unknown Album" or "<unknown>".
 */
export function displayAlbum(album: string | null | undefined): string | null {
  const text = typeof album === "string" ? album.trim() : "";
  if (!text) return null;
  const folded = text.replace(/^[[(<{]\s*|\s*[\])>}]$/g, "").trim().toLowerCase();
  if (!folded || /^(?:unknown(?: album)?|no album|untitled album|album unknown|n\/?a|none|-+)$/.test(folded)) return null;
  return text;
}

/**
 * Queue context name for tracks that did not come from a named list (for
 * example an assistant request): their shared album, else their shared artist.
 */
export function sharedTrackContextName(tracks: readonly Track[]): string | null {
  if (!tracks.length) return null;
  const shared = (value: (track: Track) => string | null) => {
    const first = value(tracks[0]!);
    return first && tracks.every(track => value(track)?.toLocaleLowerCase() === first.toLocaleLowerCase()) ? first.slice(0, 120) : null;
  };
  return shared(track => displayAlbum(track.album)) ?? shared(track => track.artist.trim() || null);
}

/** The artist line to show when a track has no artist: the "Artist - Title" prefix, then the channel/uploader, never a literal "unknown" while a hint exists. */
export function fallbackArtistLabel(track: Track): string | null {
  if (track.artist.trim()) return track.artist.trim();
  const featured = youtubeFeaturedArtist(track);
  if (featured) return featured;
  const split = /^(?<artist>[^\p{Cc}]{1,80}?)\s+[-–—]\s+\S/u.exec(track.title.trim())?.groups?.artist.trim();
  if (split) return split;
  const provenance = object(track.provenance);
  for (const key of ["channelName", "uploaderChannelTitle", "uploader", "channel"]) {
    const value = provenance[key];
    if (typeof value === "string" && value.trim()) return value.trim().replace(/\s+-\s+Topic$/i, "");
  }
  return null;
}

/** A concert song's "album" as a list reads it: the hall, then the date as everywhere else. */
export function concertAlbumName(track: { provenance?: unknown }): string | undefined {
  const concert = (track.provenance as { concert?: { date?: unknown; venue?: unknown } } | undefined)?.concert;
  if (typeof concert?.date !== "string") return undefined;
  return [typeof concert.venue === "string" ? concert.venue : "", shortConcertDate(concert.date)].filter(Boolean).join(", ");
}
