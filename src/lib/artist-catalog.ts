import type { ArtistCredit, ArtistExternalLink, ArtistProvider, ArtistRef } from "./artist-types";

const artistPaths: Record<ArtistProvider, [origin: string, path: string]> = {
  musicbrainz: ["https://musicbrainz.org", "/artist/"],
  discogs: ["https://www.discogs.com", "/artist/"],
  monochrome: ["https://tracks.monochrome.st", "/artists/"],
  spotify: ["https://open.spotify.com", "/artist/"],
  "youtube-music": ["https://music.youtube.com", "/channel/"],
};

export function artistCatalogKey(artist: ArtistRef): string {
  return `${artist.provider}:${artist.id}`;
}

export function artistCatalogUrl(artist: ArtistRef): string {
  const [origin, path] = artistPaths[artist.provider];
  return origin + path + encodeURIComponent(artist.id);
}

/**
 * Spotify's artist-album listing can omit album artists. In that case, retain
 * the exact artist-page relation as candidate evidence; release merging still
 * requires complete, ordered tracklist proof (including per-track artist).
 */
export function spotifyArtistReleaseCredits(artist: ArtistRef, artistName: string, albumArtists: readonly string[], sourceUrl: string): ArtistCredit[] {
  const names = albumArtists.map(name => name.trim()).filter(Boolean);
  if (names.length) return names.map(name => ({ name, role: "artist", sourceUrl }));
  const name = artistName.trim();
  return name ? [{ name, artist, role: "artist", creditedAs: name, joinPhrase: "", sourceUrl }] : [];
}

/** Only typed artist pages in explicit catalog relations can join a discography. */
export function linkedCatalogArtist({ url }: ArtistExternalLink): ArtistRef | null {
  let parsed: URL;
  try { parsed = new URL(url); } catch { return null; }
  if (parsed.username || parsed.password) return null;
  const path = parsed.pathname.replace(/\/$/, "");
  let match: RegExpMatchArray | null;
  switch (parsed.origin) {
    case "https://musicbrainz.org":
      match = path.match(/^\/artist\/([\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12})$/i);
      return match ? { provider: "musicbrainz", id: match[1].toLowerCase() } : null;
    case "https://www.discogs.com":
    case "https://discogs.com":
      match = path.match(/^\/artist\/(\d+)(?:-[^/]+)?$/);
      return match ? { provider: "discogs", id: match[1] } : null;
    case "https://tracks.monochrome.st":
      match = path.match(/^\/artists\/([A-Za-z0-9_-]{1,80})$/);
      return match ? { provider: "monochrome", id: match[1] } : null;
    case "https://open.spotify.com":
      match = path.match(/^\/(?:intl-[a-z]+\/)?artist\/([A-Za-z0-9]{22})$/i);
      return match ? { provider: "spotify", id: match[1] } : null;
    case "https://music.youtube.com":
      match = path.match(/^\/channel\/(UC[A-Za-z0-9_-]{22})$/);
      return match ? { provider: "youtube-music", id: match[1] } : null;
    default:
      return null;
  }
}
