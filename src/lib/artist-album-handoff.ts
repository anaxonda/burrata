import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";

export interface ArtistAlbumHandoff {
  release: ArtistReleaseRef;
  tracks: Promise<Track[]>;
}

/** Inline previews and direct album pages read the same exact provider edition. */
export async function readAlbumHandoff(
  preview: Promise<Track[]> | undefined,
  read: () => Promise<Track[]>,
): Promise<Track[]> {
  if (!preview) return read();
  const tracks = await preview;
  return tracks.length ? tracks : read();
}

/** Spotify previews are complete paged reads for this exact Spotify album. */
export function spotifyAlbumHandoff(handoff: ArtistAlbumHandoff, tracks: Track[]) {
  const { release } = handoff;
  return {
    album: {
      id: release.release.id,
      title: release.title,
      url: release.sourceUrl,
      artworkUrl: release.artworkUrls?.[0],
      releaseDate: release.releaseDate ?? release.year?.toString(),
      albumType: release.primaryType,
      totalTracks: tracks.length,
      artists: release.credits.map(credit => credit.name),
    },
    tracks,
    total: tracks.length,
    complete: true,
    nextCursor: null,
  };
}
