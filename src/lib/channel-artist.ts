import type { Track } from "./types";

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}
const fold = (value: string) => value.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();

/** The channel names a saved row may carry (the same places as `artist_fallback_is_trustworthy` in the store). */
function channelNames(provenance: Record<string, unknown>): string[] {
  const captures = Array.isArray(provenance.rawCaptures) ? provenance.rawCaptures : [];
  return [provenance.channelName, provenance.uploader, provenance.channel, object(provenance.importMetadata).channelName,
    object(provenance.remoteCatalog).channelName, ...captures.map(row => object(object(row).metadata).channelName)]
    .filter((name): name is string => typeof name === "string" && name.trim() !== "");
}

/** The uploader's name as recorded, or "" when the row does not say. */
export function recordedChannel(track: Track): string {
  return channelNames(object(track.provenance))[0]?.trim() ?? "";
}

/**
 * True when a YouTube row's artist is only the name of the channel that uploaded the video, so nothing about
 * "the artist" may be shown or looked up. A row that does not record its channel stays false: older public
 * playlist rows dropped " - Topic" from real artist channels, so their artist alone proves nothing.
 */
export function artistIsOnlyChannel(track: Track): boolean {
  if (track.provider !== "youtube") return false;
  const artist = fold(track.artist ?? "");
  const provenance = object(track.provenance);
  if (!artist || object(provenance.manualFields).artist === true) return false;
  const source = provenance.artistSource;
  if (source != null && source !== "uploader") return false;
  // The raw name: "Band - Topic" is not the artist "Band", and that is what tells a Topic channel apart.
  if (!channelNames(provenance).some(name => fold(name) === artist)) return false;

  // Anything that identifies the performer independently of the uploader keeps the artist.
  const fields = object(provenance.fieldSources);
  if (fields.artist != null) return false;
  if (Object.values(fields).some(field => {
    const evidence = object(field).evidence;
    return Array.isArray(evidence) && evidence.some(item => item === "saved-artist" || item === "artist" || item === "performer");
  })) return false;
  if (Array.isArray(provenance.artistCredits) && provenance.artistCredits.length) return false;
  const catalog = object(provenance.catalog);
  if (catalog.verified === true || (Array.isArray(catalog.artists) && catalog.artists.length)) return false;
  if (source === "uploader") return true;
  if (/vevo$|\sofficial(?: youtube)?(?: channel)?$|^official\s/i.test(track.artist.trim())) return false;
  // "Band - Song" (or "Song - Band") on Band's own channel.
  const sides = track.title.replace(/\([^)]*\)|\[[^\]]*\]/g, " ").split(/\s[-–—]\s/);
  return !(sides.length > 1 && [sides[0]!, sides.slice(1).join(" - ")].some(side => fold(side) === artist));
}
