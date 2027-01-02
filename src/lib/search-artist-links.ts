import { artistCorroborationSeed, corroborationMatchesRoute, type ArtistCorroboration, type ArtistCorroborationSeed, type ArtistOverrides } from "./artist-corroboration";
import type { ArtistProfile, ArtistProvider, ArtistRef, ArtistReleasePage } from "./artist-types";

/** What search may know about artists across sources: the stored links and the artist page's evidence check. */
export interface SearchArtistLinks {
  /** A local read, no online request. */
  stored(artist: ArtistRef): Promise<ArtistOverrides | undefined>;
  /** Runs the artist page's check (which also stores what it proves). True only for a proven link to this very artist. */
  match(anchor: ArtistRef, candidate: ArtistRef, signal: AbortSignal): Promise<boolean>;
}

export function searchArtistLinks(calls: {
  overrides: (artist: ArtistRef) => Promise<ArtistOverrides>;
  profile: (artist: ArtistRef) => Promise<ArtistProfile>;
  releases: (artist: ArtistRef) => Promise<ArtistReleasePage>;
  corroborate: (seed: ArtistCorroborationSeed, provider: ArtistProvider, signal: AbortSignal) => Promise<ArtistCorroboration>;
  /** The sources the artist page would check. */
  enabled: (provider: ArtistProvider) => boolean;
}): SearchArtistLinks {
  return {
    stored: calls.overrides,
    async match(anchor, candidate, signal) {
      if (!calls.enabled(candidate.provider)) return false;
      const [profile, releases] = await Promise.all([calls.profile(anchor), calls.releases(anchor).catch(() => null)]);
      if (signal.aborted || !corroborationMatchesRoute(profile, anchor)) return false;
      const seed = artistCorroborationSeed({ ...profile, releases: releases ?? profile.releases });
      const result = await calls.corroborate(seed, candidate.provider, signal);
      return (result.status === "linked" || result.status === "manuallyLinked") && result.artist.id === candidate.id;
    },
  };
}
