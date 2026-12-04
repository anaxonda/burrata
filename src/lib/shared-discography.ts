import type { ArtistRef, ArtistReleaseRef } from "./artist-types";

const editionSuffix = /\s*(?:\(([^()]*)\)|\[([^\[\]]*)\])\s*$/u;
const editionMarker = /\b(?:remaster(?:ed)?|deluxe|bonus|expanded|anniversary|reissue)\b/i;

export function splitAlbumEdition(title: string) {
  const labels: string[] = [];
  let base = title.trim();
  for (;;) {
    const suffix = base.match(editionSuffix);
    const label = suffix?.[1] ?? suffix?.[2];
    if (!suffix || !label || !editionMarker.test(label)) return { title: base, label: labels.reverse().join(" · ") };
    labels.push(label);
    base = base.slice(0, suffix.index).trim();
  }
}

function foldedTitle(title: string): string {
  return title.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase()
    .replace(/&/g, " and ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

function artistKey(artist: ArtistRef) {
  return `${artist.provider}:${artist.id}`;
}

type Entry = { release: ArtistReleaseRef; year: number; reissue: boolean };

export function linkedAlbumEditionProofs(releases: readonly ArtistReleaseRef[], artists: readonly ArtistRef[]): Map<string, string> {
  const linked = new Set(artists.map(artistKey));
  const result = new Map<string, string>();
  if (linked.size < 2) return result;
  const buckets = new Map<string, Entry[][]>();
  for (const release of releases) {
    const performer = release.credits.find(credit => credit.artist)?.artist;
    if (performer && !linked.has(artistKey(performer))) continue;
    const dateYear = Number(release.releaseDate?.slice(0, 4)) || 0;
    const year = release.year || dateYear;
    if (!year) continue;
    const { title, label } = splitAlbumEdition(release.title);
    const normalized = foldedTitle(title);
    if (!normalized) continue;
    const types = [release.primaryType, ...(release.secondaryTypes ?? [])].filter(Boolean).join(" ");
    const compilation = /\bcompilation\b/i.test(types);
    const type = compilation ? "album" : release.primaryType?.toLowerCase() || (/\b(?:single|ep)\b/i.exec(release.format ?? "")?.[0].toLowerCase() ?? "album");
    const version = /\blive\b/i.test(`${release.title} ${types}`) ? "live" : "studio";
    const groupKey = JSON.stringify([normalized, type, compilation, version]);
    const groups = buckets.get(groupKey) ?? [];
    const reissue = /\breissue\b/i.test(label) || Boolean(dateYear && release.year && dateYear !== release.year);
    let group = groups.find(items => items.every(item => item.year === year || (
      Math.abs(item.year - year) === 1 && item.reissue !== reissue)));
    if (!group) groups.push(group = []);
    // Track-count disagreements stay in the edition selector. This proof never
    // combines the tracks or asserts that two editions are interchangeable.
    group.push({ release, year, reissue });
    buckets.set(groupKey, groups);
  }
  for (const groups of buckets.values()) {
    for (const items of groups) {
      if (new Set(items.map(item => item.release.release.provider)).size < 2) continue;
      const proof = `discography:${items.map(item => item.release.sourceUrl).sort()[0]}`;
      for (const item of items) result.set(item.release.sourceUrl, proof);
    }
  }
  return result;
}

export function sharedAlbumArtwork(urls: readonly (string | null | undefined)[]): string[] {
  const size = (url: string) => {
    const match = url.match(/(?:[=/_-]|^)(\d{2,4})[xX](\d{2,4})(?:[/?&._-]|$)/u);
    return match ? Number(match[1]) * Number(match[2]) : 0;
  };
  return [...new Set(urls.filter((url): url is string => Boolean(url)))].sort((a, b) => size(b) - size(a));
}
