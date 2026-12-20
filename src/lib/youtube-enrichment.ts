export type EnrichmentMatch = {
  strength?: "strong" | "medium";
  source?: string;
  artist?: string;
  title?: string;
  album?: string | null;
  composer?: string | null;
  year?: string | null;
};
export type EnrichmentItem = {
  trackId: string;
  updatedAt?: string;
  state: "suggested" | "applied" | "dismissed" | "undone" | "nomatch";
  match?: EnrichmentMatch | null;
  changes?: { field: string; value: unknown }[] | null;
  track?: { id: string; title: string; artist: string; album?: string | null; artworkUrl?: string | null } | null;
};
const SOURCE_NAMES: Record<string, string> = { musicbrainz: "MusicBrainz", "youtube-music": "YouTube Music", spotify: "Spotify" };
export function enrichmentSourceName(source?: string): string {
  return (source && SOURCE_NAMES[source]) || source || "a catalog";
}
const FIELD_NAMES: Record<string, string> = { artist: "artist", album: "album", composer: "composer", releaseDate: "year", artworkUrl: "artwork" };
export function enrichmentFieldList(changes: EnrichmentItem["changes"]): string {
  const names = (changes ?? []).map(change => FIELD_NAMES[change.field] ?? change.field);
  return names.length ? names.join(", ") : "metadata";
}
/** "Daniil Trifonov · Album" style summary of a suggested match. */
export function enrichmentLooksLike(match?: EnrichmentMatch | null): string {
  if (!match) return "";
  return [match.artist, match.album].filter(Boolean).join(" · ");
}
