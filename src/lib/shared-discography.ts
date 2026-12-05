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

export function foldedTitle(title: string): string {
  return title.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase()
    .replace(/&/g, " and ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

function artistKey(artist: ArtistRef) {
  return `${artist.provider}:${artist.id}`;
}

// Matches the generic title exclusions used by catalog artist corroboration.
const genericTitles = new Set([
  "intro", "outro", "interlude", "live", "live album", "remix", "remixes", "greatest hits",
  "best of", "the best of", "grandes exitos", "lo mejor", "collection", "untitled", "demo", "demos",
  "single", "singles", "ep", "album", "track", "bonus", "bonus track", "hidden track", "instrumental",
  "self titled", "eponymous", "mixtape", "mixtapes", "compilation", "anthology", "skit", "prelude", "reprise",
]);
const subtitleSeparator = /:|\s+-\s+/u;
const numberedSubtitle = /\b(?:vol|volume|part|pt|disc|ii|2)\b/i;

type Entry = { release: ArtistReleaseRef; year: number; reissue: boolean; linkedCredit: boolean };
type Bucket = { entries: Entry[]; title: string; subtitleBase: string | undefined; hasSubtitleMatch: boolean };

function sameMusicBrainzGroup(left: ArtistReleaseRef, right: ArtistReleaseRef) {
  return Boolean(left.releaseGroupId && left.releaseGroupId === right.releaseGroupId
    && left.release.provider === "musicbrainz" && right.release.provider === "musicbrainz");
}

function matchingSubtitle(base: string, left: Entry, right: Entry) {
  if (!left.linkedCredit || !right.linkedCredit || left.year !== right.year) return false;
  const a = left.release.trackCount;
  const b = right.release.trackCount;
  if (a != null && b != null) return a === b;
  return sameMusicBrainzGroup(left.release, right.release)
    || (base.includes(" ") && !genericTitles.has(base));
}

export function linkedAlbumEditionProofs(
  releases: readonly ArtistReleaseRef[], artists: readonly ArtistRef[], artistNames: readonly string[] = [],
): Map<string, string> {
  const linked = new Set(artists.map(artistKey));
  const linkedNames = new Set(artistNames.map(foldedTitle).filter(Boolean));
  const result = new Map<string, string>();
  if (!linked.size) return result;
  const buckets = new Map<string, Map<string, Bucket[]>>();
  for (const release of releases) {
    const referencedCredits = release.credits.flatMap(({ artist }) => artist ? [artist] : []);
    const linkedId = referencedCredits.some(artist => linked.has(artistKey(artist)));
    const linkedCredit = linkedId || release.credits.some(credit => !credit.artist && linkedNames.has(foldedTitle(credit.name)));
    if (referencedCredits.length && !linkedCredit) continue;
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
    const separator = subtitleSeparator.exec(title);
    const subtitleBase = separator && !numberedSubtitle.test(title.slice(separator.index + separator[0].length))
      ? foldedTitle(title.slice(0, separator.index)) : undefined;
    const groupKey = JSON.stringify([type, compilation, version]);
    const byTitle = buckets.get(groupKey) ?? new Map<string, Bucket[]>();
    const groups = byTitle.get(normalized) ?? [];
    const reissue = /\breissue\b/i.test(label) || Boolean(dateYear && release.year && dateYear !== release.year);
    let group = groups.find(bucket => bucket.entries.every(item =>
      item.year === year || (Math.abs(item.year - year) === 1 && item.reissue !== reissue)));
    if (!group) {
      group = { entries: [], title: normalized, subtitleBase, hasSubtitleMatch: false };
      groups.push(group);
    } else if (group.subtitleBase !== subtitleBase) {
      group.subtitleBase = undefined;
    }
    // Track-count disagreements stay in the edition selector. This proof never
    // combines the tracks or asserts that two editions are interchangeable.
    group.entries.push({ release, year, reissue, linkedCredit });
    byTitle.set(normalized, groups);
    buckets.set(groupKey, byTitle);
  }
  for (const byTitle of buckets.values()) {
    const groups = [...byTitle.values()].flat();
    const joined = new Set<Bucket>();
    for (const group of groups) {
      if (!group.subtitleBase || group.hasSubtitleMatch || joined.has(group)) continue;
      const bases = byTitle.get(group.subtitleBase) ?? [];
      const base = bases.find(candidate => candidate !== group && !candidate.hasSubtitleMatch && !joined.has(candidate)
        && candidate.entries.every(left => group.entries.every(right => matchingSubtitle(candidate.title, left, right))));
      if (!base) continue;
      // A subtitle proof can join two MusicBrainz anchors, but must not
      // also collapse different MusicBrainz releases of either exact title.
      if ([base, group].some(item => new Set(item.entries
        .filter(({ release }) => release.release.provider === "musicbrainz")
        .map(({ release }) => release.releaseGroupId ?? release.release.id)).size > 1)) continue;
      base.entries.push(...group.entries);
      base.hasSubtitleMatch = true;
      joined.add(group);
    }
    for (const group of groups) {
      if (joined.has(group)) continue;
      const items = group.entries;
      if (!group.hasSubtitleMatch && (linked.size < 2 || new Set(items.map(item => item.release.release.provider)).size < 2)) continue;
      const proof = `${group.hasSubtitleMatch ? "discography-subtitle" : "discography"}:${items.map(item => item.release.sourceUrl).sort()[0]}`;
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
