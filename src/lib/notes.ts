import { call } from "./api";
import type { Track } from "./types";

export type NoteKind = "artist" | "album" | "track" | "playlist" | "playlist_entry" | "work" | "work_recording";

/** Mirrors storage::notes::Note plus the service's level label. */
export type Note = {
  id: string;
  targetKind: NoteKind;
  targetKey: string;
  targetLabel: string;
  body: string;
  conflictTexts?: string[];
  positionSeconds?: number;
  createdAt: string;
  updatedAt: string;
  level?: string;
};

/** A track note pinned to a time on the progress bar. */
export type NoteAnchor = { id: string; positionSeconds: number; body: string };

/** `version` is a track note bound to this one source version (absent from older servers). */
export type NoteMarkerSet = { entry: boolean; track: boolean; album: boolean; artist: boolean; version?: boolean };
export const NO_MARKERS: NoteMarkerSet = { entry: false, track: false, album: false, artist: false, version: false };

export const NOTES_CHANGED_EVENT = "notes-changed";

/** Where a note is shown. Colour and shape both differ so no legend is needed. */
export type MarkerKind = "entry" | "version" | "track" | "album" | "artist";
export const MARKER_GLYPH: Record<MarkerKind, string> = { entry: "▣", version: "◆", track: "✎", album: "●", artist: "●" };
export const MARKER_LABEL: Record<MarkerKind, string> = {
  entry: "Note about this playlist entry",
  version: "Note about this version of the track only",
  track: "Note about this track",
  album: "Note about this album",
  artist: "Note about this artist",
};
/** A note level the editor offers: a note kind, or the version-only flavour of a track note. */
export type NoteLevel = NoteKind | "version";
export const LEVEL_LABEL: Record<NoteKind, string> = {
  playlist_entry: "Only in this playlist",
  playlist: "Playlist",
  track: "This track",
  album: "Album",
  artist: "Artist",
  work: "Work",
  work_recording: "Recording of a work",
};

/** Markers a row shows, in reading order (entry marker leads the row). */
export function activeMarkers(set: NoteMarkerSet | undefined): MarkerKind[] {
  if (!set) return [];
  return (["entry", "version", "track", "album", "artist"] as const).filter(kind => set[kind]);
}

export const markerNoteKind = (kind: MarkerKind): NoteKind => (kind === "entry" ? "playlist_entry" : kind === "version" ? "track" : kind);

/** Whether a stored note is the version-only flavour of a track note. */
export const isVersionNote = (note: Pick<Note, "targetKind" | "targetKey">): boolean => note.targetKind === "track" && note.targetKey.startsWith("version:");
/** The editor level a stored note belongs to. */
export const noteLevelOf = (note: Pick<Note, "targetKind" | "targetKey">): NoteLevel => (isVersionNote(note) ? "version" : note.targetKind);

export type NoteLevelChoice = { kind: NoteLevel; label: string; description: string };

/**
 * Levels the editor offers for a track. In a playlist the entry level is
 * offered first and is the default ("Only in this playlist"); elsewhere the
 * track is the default.
 */
export function noteLevelChoices(context: { inPlaylist: boolean; hasAlbum: boolean; hasArtist: boolean; hasVersion?: boolean }): NoteLevelChoice[] {
  const choices: NoteLevelChoice[] = [];
  if (context.inPlaylist) choices.push({ kind: "playlist_entry", label: "Only in this playlist", description: "Why this track is in this list; not shown elsewhere" });
  choices.push({ kind: "track", label: context.inPlaylist ? "About this track (everywhere)" : "This track", description: "Shown wherever this recording appears, from any source" });
  if (context.hasVersion) choices.push({ kind: "version", label: "This version only", description: "Bound to this source or edition of the track (e.g. this live cut or remaster); other sources do not show it" });
  if (context.hasAlbum) choices.push({ kind: "album", label: "The album", description: "Shown on every track of this album" });
  if (context.hasArtist) choices.push({ kind: "artist", label: "The artist", description: "Shown on the artist and all their tracks" });
  return choices;
}

export function defaultNoteLevel(context: { inPlaylist: boolean }): NoteLevel {
  return context.inPlaylist ? "playlist_entry" : "track";
}

export type NoteRowRef = { trackId: string; title: string; artist: string; album?: string | null; albumArtist?: string | null; position?: number };

export function noteRowRef(track: Track, position?: number): NoteRowRef {
  return { trackId: track.id, title: track.title, artist: track.artist, album: track.album ?? null, albumArtist: track.albumArtist ?? null, ...(position === undefined ? {} : { position }) };
}

export async function noteMarkers(rows: NoteRowRef[], playlistId?: string | null): Promise<NoteMarkerSet[]> {
  return (await call<NoteMarkerSet[]>("notes_markers", { rows, playlistId: playlistId ?? null })) ?? [];
}
export async function noteStack(args: Record<string, unknown>) {
  return call<{ notes: Note[] }>("notes_get", { args });
}
export async function noteFor(args: Record<string, unknown>) {
  return call<{ note: Note | null; kind: NoteKind; targetKey: string }>("notes_get", { args });
}
export async function listNotes(args: { kind?: NoteKind; query?: string; limit?: number; cursor?: string } = {}) {
  return call<{ notes: Note[]; total: number; nextCursor: string | null }>("notes_list", { args });
}

/** Target keys of every note of one kind (for markers on rows without their own marker batch). */
export async function notedTargetKeys(kind: NoteKind): Promise<Set<string>> {
  const keys = new Set<string>();
  let cursor: string | undefined;
  for (let page = 0; page < 20; page++) {
    const result = await listNotes({ kind, limit: 100, ...(cursor ? { cursor } : {}) });
    for (const note of result?.notes ?? []) keys.add(note.targetKey);
    if (!result?.nextCursor) break;
    cursor = result.nextCursor;
  }
  return keys;
}

/** Ids of every playlist that has a note (for sidebar badges). */
export async function notedPlaylistIds(): Promise<Set<string>> {
  const ids = new Set<string>();
  let cursor: string | undefined;
  for (let page = 0; page < 20; page++) {
    const result = await listNotes({ kind: "playlist", limit: 100, ...(cursor ? { cursor } : {}) });
    for (const note of result?.notes ?? []) ids.add(note.targetKey);
    if (!result?.nextCursor) break;
    cursor = result.nextCursor;
  }
  return ids;
}

export function notifyNotesChanged() {
  window.dispatchEvent(new CustomEvent(NOTES_CHANGED_EVENT));
}
export async function saveNote(args: Record<string, unknown>): Promise<Note> {
  const result = await call<{ note: Note }>("notes_set", { args });
  notifyNotesChanged();
  return result.note;
}
export async function removeNote(args: Record<string, unknown>): Promise<boolean> {
  const result = await call<{ deleted: boolean }>("notes_delete", { args });
  notifyNotesChanged();
  return result.deleted;
}

// --- Safe markdown subset: paragraphs, **bold**, *italic*, [links](https://…), lists. No HTML, no images.

export type NoteInline =
  | { kind: "text"; text: string }
  | { kind: "bold"; children: NoteInline[] }
  | { kind: "italic"; children: NoteInline[] }
  | { kind: "link"; href: string; text: string };
export type NoteBlock =
  | { kind: "paragraph"; children: NoteInline[] }
  | { kind: "list"; ordered: boolean; items: NoteInline[][] };

const SAFE_LINK = /^(https?:\/\/[^\s<>"']+|mailto:[^\s<>"']+)$/i;

/** Only http(s) and mailto links are ever produced; anything else stays text. */
export function safeNoteLink(href: string): string | null {
  const trimmed = href.trim();
  return SAFE_LINK.test(trimmed) ? trimmed : null;
}

export function parseInline(source: string, depth = 0): NoteInline[] {
  const out: NoteInline[] = [];
  let text = "";
  const flush = () => { if (text) { out.push({ kind: "text", text }); text = ""; } };
  let index = 0;
  while (index < source.length) {
    const rest = source.slice(index);
    let match: RegExpExecArray | null;
    if (depth < 3 && (match = /^\*\*([^*]+?)\*\*/.exec(rest) ?? /^__([^_]+?)__/.exec(rest))) {
      flush(); out.push({ kind: "bold", children: parseInline(match[1]!, depth + 1) }); index += match[0].length; continue;
    }
    if (depth < 3 && (match = /^\*([^*\s][^*]*?)\*/.exec(rest) ?? /^_([^_\s][^_]*?)_(?![A-Za-z0-9])/.exec(rest))) {
      if (index === 0 || !/[A-Za-z0-9]/.test(source[index - 1]!) || rest[0] === "*") {
        flush(); out.push({ kind: "italic", children: parseInline(match[1]!, depth + 1) }); index += match[0].length; continue;
      }
    }
    if ((match = /^\[([^\]\n]{1,200})\]\(([^)\s]{1,2000})\)/.exec(rest))) {
      const href = safeNoteLink(match[2]!);
      if (href) { flush(); out.push({ kind: "link", href, text: match[1]! }); index += match[0].length; continue; }
    }
    if ((match = /^(https?:\/\/[^\s<>"')\]]+[^\s<>"')\].,;:!?])/.exec(rest))) {
      const href = safeNoteLink(match[1]!);
      if (href) { flush(); out.push({ kind: "link", href, text: match[1]! }); index += match[1]!.length; continue; }
    }
    text += source[index]; index++;
  }
  flush();
  return out;
}

export function parseNoteMarkdown(body: string): NoteBlock[] {
  const blocks: NoteBlock[] = [];
  let paragraph: string[] = [];
  let list: { ordered: boolean; items: NoteInline[][] } | null = null;
  const endParagraph = () => {
    if (paragraph.length) blocks.push({ kind: "paragraph", children: parseInline(paragraph.join("\n")) });
    paragraph = [];
  };
  const endList = () => { if (list) blocks.push({ kind: "list", ordered: list.ordered, items: list.items }); list = null; };
  for (const raw of body.replace(/\r\n?/g, "\n").split("\n")) {
    const line = raw.trimEnd();
    const bullet = /^\s{0,3}[-*+]\s+(.*)$/.exec(line);
    const numbered = /^\s{0,3}\d{1,3}[.)]\s+(.*)$/.exec(line);
    if (bullet || numbered) {
      endParagraph();
      const ordered = Boolean(numbered);
      if (list && list.ordered !== ordered) endList();
      list ??= { ordered, items: [] };
      list.items.push(parseInline((bullet ?? numbered)![1]!));
    } else if (!line.trim()) {
      endParagraph(); endList();
    } else {
      endList(); paragraph.push(line);
    }
  }
  endParagraph(); endList();
  return blocks;
}

/** First line of a note without markdown syntax, for list rows and tooltips. */
export function noteSummary(body: string, max = 140): string {
  const plain = body.replace(/\[([^\]]*)\]\([^)]*\)/g, "$1").replace(/[*_`#>]+/g, "").replace(/^\s*[-+]\s+/gm, "").replace(/\s+/g, " ").trim();
  return plain.length > max ? `${plain.slice(0, max - 1)}…` : plain;
}

/** Anchored track notes of a note stack, in time order. */
export function noteAnchors(notes: readonly Note[]): NoteAnchor[] {
  return notes
    .filter(note => note.targetKind === "track" && typeof note.positionSeconds === "number" && Number.isFinite(note.positionSeconds) && note.positionSeconds >= 0)
    .map(note => ({ id: note.id, positionSeconds: note.positionSeconds as number, body: note.body }))
    .sort((left, right) => left.positionSeconds - right.positionSeconds);
}

/**
 * Ids of the tracks that have a note about them: their own track note, a
 * playlist-entry note, or (with `includeAlbum`) a note on their album.
 */
export async function notedTrackIds(tracks: readonly Track[], options: { includeAlbum?: boolean } = {}): Promise<Set<string>> {
  const noted = new Set<string>();
  const unique = [...new Map(tracks.map(track => [track.id, track])).values()];
  for (let start = 0; start < unique.length; start += 400) {
    const chunk = unique.slice(start, start + 400);
    const sets = (await noteMarkers(chunk.map(track => noteRowRef(track)))) ?? [];
    chunk.forEach((track, index) => {
      const set = sets[index];
      if (set && (set.track || set.version || set.entry || (options.includeAlbum && set.album))) noted.add(track.id);
    });
  }
  return noted;
}

export type AlbumNoteSummary = { note: boolean; trackNotes: number };

/** Text of the album-card badge, or null when there is nothing to show. */
export function albumNoteBadge(summary: AlbumNoteSummary | undefined): string | null {
  if (!summary || (!summary.note && summary.trackNotes <= 0)) return null;
  const tracks = summary.trackNotes > 0 ? `${summary.trackNotes} track ${summary.trackNotes === 1 ? "note" : "notes"}` : "";
  return summary.note ? (tracks ? `Note · ${tracks}` : "Note") : tracks;
}

// Cards ask one at a time; requests made in the same tick go out as one batch.
let pendingAlbums: { artist: string; album: string; resolve: (summary: AlbumNoteSummary) => void }[] = [];
export function albumNoteSummary(artist: string, album: string): Promise<AlbumNoteSummary> {
  return new Promise(resolve => {
    if (!pendingAlbums.length) {
      queueMicrotask(async () => {
        const batch = pendingAlbums;
        pendingAlbums = [];
        let summaries: AlbumNoteSummary[] = [];
        try { summaries = (await call<AlbumNoteSummary[]>("notes_album_summaries", { albums: batch.map(({ artist, album }) => ({ artist, album })) })) ?? []; } catch { /* badges are optional */ }
        batch.forEach((request, index) => request.resolve(summaries[index] ?? { note: false, trackNotes: 0 }));
      });
    }
    pendingAlbums.push({ artist, album, resolve });
  });
}
