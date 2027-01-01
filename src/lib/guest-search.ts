import { identityProviders } from "./artist-corroboration";
import type { ArtistProvider } from "./artist-types";
import type { GuestSwitches } from "./my-permissions";

/** The online sources a party guest may search (the server allow-lists the same ids; Spotify and Soulseek stay the host's). */
export const GUEST_SEARCH_SOURCES: { id: string; name: string; kinds?: string[] }[] = [
  { id: "musicbrainz", name: "MusicBrainz" }, { id: "discogs", name: "Discogs" }, { id: "monochrome", name: "Monochrome", kinds: ["track", "artist", "album"] },
  { id: "deezer", name: "Deezer", kinds: ["track"] }, { id: "itunes", name: "iTunes Search", kinds: ["track"] },
  { id: "youtube", name: "YouTube" }, { id: "youtube-music", name: "YouTube Music", kinds: ["track", "artist", "album"] },
  { id: "soundcloud", name: "SoundCloud" }, { id: "bandcamp", name: "Bandcamp", kinds: ["track", "artist", "album"] },
];

export function publicSuggestionProvider(id: unknown): id is ArtistProvider | "deezer" {
  return GUEST_SEARCH_SOURCES.some(source => source.id === id)
    && id !== "discogs" && id !== "spotify"
    && (id === "deezer" || identityProviders.some(provider => provider === id));
}

/** Spotify access and the public catalog are independent grants. */
export function guestArtistProviders(permissions: GuestSwitches | null | undefined): ArtistProvider[] {
  return identityProviders.filter(provider => provider === "spotify"
    ? permissions?.spotify === "search" || permissions?.spotify === "playlists"
    : permissions?.searchOnline === true);
}
