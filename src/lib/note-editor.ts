import type { Track } from "./types";
import type { NoteKind, NoteLevel } from "./notes";

export const OPEN_NOTE_EDITOR = "open-note-editor";

/**
 * What the editor was opened for. A track request offers the level picker
 * (entry / track / album / artist); a fixed `target` edits exactly one note
 * (album page, artist page, playlist header).
 */
export type NoteEditorRequest = {
  track?: Track;
  playlistId?: string | null;
  /** 0-based position of the row in the playlist. */
  position?: number | null;
  /** Playlist entry occurrence (survives reorders); preferred over `position`. */
  occurrenceId?: string | null;
  initialKind?: NoteLevel;
  /** Current playback position, offered as a time anchor for track notes. */
  currentPosition?: number;
  target?: { kind: NoteKind; label: string; args: Record<string, unknown> };
};

export function openNoteEditor(request: NoteEditorRequest) {
  window.dispatchEvent(new CustomEvent<NoteEditorRequest>(OPEN_NOTE_EDITOR, { detail: request }));
}

/** Arguments of the notes_* commands that address `kind` for this request. */
export function noteTargetArgs(request: NoteEditorRequest, level: NoteLevel): Record<string, unknown> {
  if (request.target) return { ...request.target.args, kind: request.target.kind };
  const kind: NoteKind = level === "version" ? "track" : level;
  const args: Record<string, unknown> = { kind, trackId: request.track?.id, ...(level === "version" ? { versionOnly: true } : {}) };
  if (kind === "playlist_entry") {
    args.playlistId = request.playlistId;
    if (request.occurrenceId) args.occurrenceId = request.occurrenceId;
    else args.position = request.position;
  }
  return args;
}

export function noteTargetTitle(request: NoteEditorRequest): string {
  if (request.target) return request.target.label;
  return request.track ? `${request.track.title}${request.track.artist ? ` — ${request.track.artist}` : ""}` : "Note";
}

/** Level picker defaults for a track opened from a row. */
export function trackEditorContext(request: NoteEditorRequest) {
  const track = request.track;
  return {
    inPlaylist: Boolean(request.playlistId) && (Boolean(request.occurrenceId) || typeof request.position === "number" && request.position >= 0),
    hasAlbum: Boolean(track?.album?.trim()),
    hasArtist: Boolean(track?.artist?.trim()),
    hasVersion: Boolean(track?.id),
  };
}
