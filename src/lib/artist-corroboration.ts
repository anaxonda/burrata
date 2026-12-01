import { artistCatalogKey } from "./artist-catalog";
import type { ArtistProfile, ArtistProvider, ArtistRef } from "./artist-types";

export const identityProviders: readonly ArtistProvider[] = [
  "musicbrainz", "youtube-music", "spotify", "bandcamp", "discogs", "monochrome",
];

export type ArtistCorroboration =
  | { status: "linked"; artist: ArtistRef; evidence: { rule: "E1" | "E2" | "E3" } }
  | { status: "possible"; artists: ArtistRef[] }
  | { status: "manuallyLinked"; artist: ArtistRef }
  | { status: "notLinked" | "manuallyUnlinked" };

export interface ArtistOverrides {
  links: ArtistRef[];
  unlinks: ArtistRef[];
}

export type ArtistOverrideDecision = "link" | "unlink" | "clear";

export function artistCorroborationSeed(profile: ArtistProfile) {
  const artist = profile.artist.artist;
  const releases = (profile.releases?.items ?? [])
    .filter(row => row.release.provider === artist.provider && row.title.length <= 1024)
    .slice(0, 100)
    .map(row => ({
      title: row.title, year: row.year, trackCount: row.trackCount,
      single: row.primaryType?.toLowerCase() === "single",
    }));
  const recordings = (profile.topTracks ?? []).filter(track =>
    (track.provider === artist.provider || (artist.provider === "youtube-music" && track.provider === "youtube"))
    && track.title.length <= 1024,
  ).slice(0, 100).map(track => {
    const provenance = track.provenance as { releaseId?: unknown; albumBrowseId?: unknown } | null;
    const release = [provenance?.releaseId, provenance?.albumBrowseId, track.album]
      .find(id => typeof id === "string" && !!id.trim() && id.length <= 1024);
    return {
      title: track.title, durationSeconds: track.durationSeconds,
      isrc: track.isrc && track.isrc.length <= 32 ? track.isrc : undefined,
      releaseId: release,
    };
  });
  return {
    artist, name: profile.artist.name,
    aliases: artist.provider === "musicbrainz" ? profile.aliases.filter(alias => alias.length <= 512).slice(0, 32) : [],
    catalog: { releases, recordings },
  };
}

export type ArtistCorroborationSeed = ReturnType<typeof artistCorroborationSeed>;
export type ArtistCorroborationLookup = (
  seed: ArtistCorroborationSeed,
  provider: ArtistProvider,
  signal: AbortSignal,
) => Promise<ArtistCorroboration>;

export function corroborationMatchesRoute(profile: ArtistProfile, selected: ArtistRef): boolean {
  return profile.artist.artistType !== "Label" && artistCatalogKey(profile.artist.artist) === artistCatalogKey(selected);
}
