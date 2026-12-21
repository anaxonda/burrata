import { releaseYear } from "./release-year";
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

const leadingArticle = /^(?:la|el|los|las|the|les|le|der|die|das)\s+/u;
const creditJoin = /\s+(?:y|and|e|et|with|con|feat\.?|featuring|ft\.?|x)\s+|\s*[,&;]\s*|\s+\/\s+/giu;
const nonPerformerRole = /composer|lyric|writer|arranger|producer|engineer|conduct|mix|master/i;

function creditNameParts(name: string): string[] {
  return [...new Set(name.split(creditJoin).map(part => foldedTitle(part).replace(leadingArticle, "")).filter(Boolean))];
}

// A "Composer: " title prefix is dropped only when that composer (or the
// composer's surname) is one of the release credits.
function stripComposerPrefix(title: string, composers: ReadonlySet<string>): string {
  const colon = title.indexOf(":");
  if (colon <= 0) return title;
  const prefix = foldedTitle(title.slice(0, colon));
  if (!prefix || !title.slice(colon + 1).trim()) return title;
  return composers.has(prefix) ? title.slice(colon + 1).trim() : title;
}

function creditSurnames(releases: readonly ArtistReleaseRef[]) {
  return new Set(releases.flatMap(({ credits }) => credits.flatMap(({ name }) => {
    const folded = foldedTitle(name);
    return folded ? [folded, folded.split(" ").pop()!] : [];
  })));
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

type Entry = {
  release: ArtistReleaseRef; year: number; reissue: boolean; linkedCredit: boolean;
  digital: boolean; creditSet: Set<string>; short: boolean;
};
type Bucket = { entries: Entry[]; title: string; subtitleBase: string | undefined; hasSubtitleMatch: boolean };

function sameMusicBrainzGroup(left: ArtistReleaseRef, right: ArtistReleaseRef) {
  return Boolean(left.releaseGroupId && left.releaseGroupId === right.releaseGroupId
    && left.release.provider === "musicbrainz" && right.release.provider === "musicbrainz");
}

function sameCreditSet(left: Entry, right: Entry) {
  return left.creditSet.size > 0 && left.creditSet.size === right.creditSet.size
    && [...left.creditSet].every(name => right.creditSet.has(name));
}

function compatibleYears(left: Entry, right: Entry) {
  // Short or generic one-word titles need the exact year and the same credit set.
  if (left.short || right.short) {
    return left.year === right.year && sameCreditSet(left, right);
  }
  if (left.year === right.year) return true;
  const gap = Math.abs(left.year - right.year);
  if (gap === 1 && left.reissue !== right.reissue) return true;
  if (gap > 3 || !left.linkedCredit || !right.linkedCredit) return false;
  const a = left.release.trackCount;
  const b = right.release.trackCount;
  return a == null || b == null || a === b || left.reissue || right.reissue || left.digital || right.digital;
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
  const linkedNames = new Set(artistNames.flatMap(name => [foldedTitle(name), foldedTitle(name).replace(leadingArticle, "")]).filter(Boolean));
  const result = new Map<string, string>();
  if (!linked.size) return result;
  const creditNames = creditSurnames(releases);
  const buckets = new Map<string, Map<string, Bucket[]>>();
  for (const release of releases) {
    const referencedCredits = release.credits.flatMap(({ artist }) => artist ? [artist] : []);
    const linkedId = referencedCredits.some(artist => linked.has(artistKey(artist)));
    // Bandcamp credits may carry a band/label page ref that differs from the linked
    // ref, so only for Bandcamp an exact folded name match also counts as linked.
    const bandcamp = release.release.provider === "bandcamp";
    const linkedCredit = linkedId || release.credits.some(credit => (!credit.artist || bandcamp)
      && (linkedNames.has(foldedTitle(credit.name)) || (!credit.artist && creditNameParts(credit.name).some(part => linkedNames.has(part)))));
    if (referencedCredits.length && !linkedCredit) continue;
    const dateYear = Number(releaseYear(release.releaseDate)) || 0;
    const year = release.year || dateYear;
    if (!year) continue;
    const { title: editionTitle, label } = splitAlbumEdition(release.title);
    const title = stripComposerPrefix(editionTitle, creditNames);
    const normalized = foldedTitle(title);
    if (!normalized) continue;
    const types = [release.primaryType, ...(release.secondaryTypes ?? [])].filter(Boolean).join(" ");
    const compilation = /\bcompilation\b|\bcomp\b/i.test(`${types} ${release.format ?? ""}`);
    const type = compilation ? "album" : release.primaryType?.toLowerCase() || (/\b(?:single|ep)\b/i.exec(release.format ?? "")?.[0].toLowerCase() ?? "album");
    // A Live or Compilation secondary type alone never splits a group; only a
    // "live" word in the title does, and the title fold already separates those.
    const version = /\blive\b/i.test(release.title) ? "live" : "studio";
    const separator = subtitleSeparator.exec(title);
    const subtitleBase = separator && !numberedSubtitle.test(title.slice(separator.index + separator[0].length))
      ? foldedTitle(title.slice(0, separator.index)) : undefined;
    const groupKey = JSON.stringify([type, version]);
    const byTitle = buckets.get(groupKey) ?? new Map<string, Bucket[]>();
    const groups = byTitle.get(normalized) ?? [];
    const reissue = /\breissue\b/i.test(label) || Boolean(dateYear && release.year && dateYear !== release.year);
    const entry: Entry = {
      release, year, reissue, linkedCredit,
      digital: ["bandcamp", "monochrome", "spotify", "youtube-music"].includes(release.release.provider)
        || /\b(?:digital|dig|file)\b/i.test(release.format ?? ""),
      creditSet: new Set(release.credits.filter(credit => !nonPerformerRole.test(credit.role)).flatMap(credit => creditNameParts(credit.name))),
      short: !normalized.includes(" ") && normalized.length <= 6,
    };
    let group = groups.find(bucket => bucket.entries.every(item => compatibleYears(item, entry)));
    if (!group) {
      group = { entries: [], title: normalized, subtitleBase, hasSubtitleMatch: false };
      groups.push(group);
    } else if (group.subtitleBase !== subtitleBase) {
      group.subtitleBase = undefined;
    }
    // Track-count disagreements stay in the edition selector. This proof never
    // combines the tracks or asserts that two editions are interchangeable.
    group.entries.push(entry);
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
