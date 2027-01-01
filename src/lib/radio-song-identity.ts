import { normalizeRecordingIsrc } from "./recording-information";
import type { NativePlaybackSnapshot, Track } from "./types";

// This flag belongs to UI rows only. Send it only for writes that consume it.
export function broadcast(track: Track): Track {
  return radioSongTrackIdentity(track.id) && track.provider === "radio_song"
    ? { ...track, freshBroadcast: true } : track;
}

export function broadcastWrite(track: Track): Track {
  if (!track.freshBroadcast) return track;
  const { freshBroadcast, ...row } = track;
  return { ...row, provenance: { ...track.provenance as object, freshBroadcast } };
}

// Same normalization as prepare_broadcast in the service.
export function radioDetail(album?: string | null, isrc?: string | null) {
  const code = normalizeRecordingIsrc(isrc);
  return code ? `isrc:${code}` : `album:${(album ?? "").split(/\p{White_Space}+/u).filter(Boolean).join(" ").toLowerCase()}`;
}

export function observationKey(track: Track) {
  return track.freshBroadcast ? `${track.id}#${radioDetail(track.album, track.isrc)}` : track.id;
}

/** Project a canonical radio-song listing ID into storage identity fields. */
export function radioSongTrackIdentity(
  id: string,
): { id: string; provider: "radio_song"; providerId: string } | null {
  const prefix = "radio_song:";
  if (!id.startsWith(prefix)) return null;

  const providerId = id.slice(prefix.length);
  if (!/^[a-f0-9]{64}$/.test(providerId)) return null;

  return { id, provider: "radio_song", providerId };
}

export type RadioSongSnapshot = {
  id: string;
  artist?: unknown;
  title?: unknown;
  track?: unknown;
  metadata?: unknown;
  stationName?: unknown;
};

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

/**
 * Project native radio metadata into the canonical song track used for
 * favorites. Never inherit the live station stream track's provenance.
 */
export function radioSongTrackFromSnapshot(radio: RadioSongSnapshot): Track | null {
  const identity = radioSongTrackIdentity(radio.id);
  if (!identity) return null;

  if (radio.track != null) {
    const candidate = record(radio.track);
    const provenance = record(candidate?.provenance);
    const metadata = record(radio.metadata);
    const expectedArtist = typeof metadata?.artist === "string" ? metadata.artist : radio.artist;
    const expectedTitle = typeof metadata?.title === "string" ? metadata.title : radio.title;
    if (
      !candidate ||
      candidate.id !== identity.id ||
      candidate.provider !== identity.provider ||
      candidate.providerId !== identity.providerId ||
      candidate.sourceUrl !== "" ||
      provenance === null ||
      provenance.sourceKind !== "radioSong" ||
      "radioStreamUrl" in provenance ||
      typeof candidate.artist !== "string" ||
      typeof candidate.title !== "string" ||
      (typeof expectedArtist === "string" && candidate.artist.trim() !== expectedArtist.trim()) ||
      (typeof expectedTitle === "string" && candidate.title.trim() !== expectedTitle.trim()) ||
      (typeof metadata?.stationId === "string" && provenance.radioStationId !== metadata.stationId)
    ) return null;
    return candidate as unknown as Track;
  }

  const metadata = record(radio.metadata);
  if (!metadata || typeof metadata.artist !== "string" || typeof metadata.title !== "string") return null;
  const identifiers = record(metadata.identifiers);
  const stationId = typeof metadata.stationId === "string" ? metadata.stationId : "";
  if (!stationId) return null;
  const stationName = typeof radio.stationName === "string" ? radio.stationName : "";
  const artworkUrl = typeof metadata.artworkUrl === "string" ? metadata.artworkUrl : undefined;
  const album = typeof metadata.album === "string" ? metadata.album : undefined;
  const confidence = typeof metadata.metadataConfidence === "string" ? metadata.metadataConfidence : "";
  const observedAt = typeof metadata.observedAt === "string" ? metadata.observedAt : null;
  const recognitionIdentifiers = identifiers ? {
    ...(typeof identifiers.isrc === "string" ? { isrc: identifiers.isrc } : {}),
    ...(typeof identifiers.shazamId === "string" ? { shazamId: identifiers.shazamId } : {}),
    ...(typeof identifiers.appleMusicUrl === "string" ? { appleMusicUrl: identifiers.appleMusicUrl } : {}),
  } : null;
  const isrc = normalizeRecordingIsrc(identifiers?.isrc) ?? undefined;

  return {
    ...identity,
    sourceUrl: "",
    artist: metadata.artist.trim(),
    title: metadata.title.trim(),
    album,
    artworkUrl,
    isrc,
    favorite: false,
    provenance: {
      sourceKind: "radioSong",
      identity: "unverified station metadata",
      catalogVerified: false,
      radioStationId: stationId,
      radioStationName: stationName,
      radioMetadataConfidence: confidence,
      recognitionIdentifiers,
      radioObservedAt: observedAt,
    },
  };
}

export function isStationPlaybackTrack(track: Track | null | undefined): boolean {
  return Boolean(track && (track.provider === "radioparadise" || track.provider === "internet-radio" ||
    track.provider === "radio" && (track.provenance as { sourceKind?: string } | undefined)?.sourceKind === "radio"));
}

/** A directory station tuned without saving it. Nothing may write it to the library, Liked Songs, playlists or history. */
export function isTemporaryStation(track: Track | null | undefined): boolean {
  return (track?.provenance as { temporaryRadioDirectory?: boolean } | null | undefined)?.temporaryRadioDirectory === true;
}

/** Preserve the playing station identity for controls and Info. Only song
 * fields belong in a lyrics lookup, never the stream runtime or station album. */
export function webRadioTrack(station: Track, radio: NativePlaybackSnapshot["radioNowPlaying"]): Track {
  const provenance = record(station.provenance);
  const stationId = provenance?.stationId || station.providerId;
  const metadata = radio === undefined ? record(provenance?.radioMetadata) : radio?.metadata;
  const text = (value: unknown) => typeof value === "string" ? value.trim() : "";
  const artist = text(metadata?.artist) || text(radio?.artist) || text(radio?.track?.artist);
  const title = text(metadata?.title) || text(radio?.title) || text(radio?.track?.title);
  if (!artist || !title || (metadata?.stationId && metadata.stationId !== stationId)) {
    return { ...station, provenance: { ...provenance, radioMetadata: null } };
  }
  const duration = metadata?.durationSeconds ?? radio?.track?.durationSeconds;
  return {
    ...station, artist, title,
    album: text(metadata?.album) || radio?.track?.album || null,
    durationSeconds: typeof duration === "number" && Number.isFinite(duration) && duration > 0 ? duration : 0,
    artworkUrl: text(metadata?.artworkUrl) || radio?.track?.artworkUrl || station.artworkUrl,
    sourceUrl: text(metadata?.sourceUrl) || station.sourceUrl,
    provenance: { ...provenance, radioStationName: radio?.stationName || station.title,
      radioStationId: stationId, radioMetadata: { ...metadata, stationId, artist, title, durationSeconds: duration } },
  };
}
