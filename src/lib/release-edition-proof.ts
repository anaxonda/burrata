import type { ArtistCredit, ArtistRef, ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";
import { completeLibraryAlbumTrackCount } from "./library";
import { accentFoldMatchingText, canonicalMatchingText, compareArtistNames, compareRecordingTitles, type MatchingTextAgreement } from "./matching-text";
import { normalizeRecordingIsrc } from "./recording-information";

type Credit = Pick<ArtistCredit, "name" | "artist" | "role" | "joinPhrase">;
type ReleaseEditionType = "album" | "single" | "ep" | "";
type ReleaseEditionBucket = Readonly<{ title: string; type: ReleaseEditionType }>;
export type ReleaseEditionPair = readonly [ArtistReleaseRef, ArtistReleaseRef];
export interface ReleaseEditionOptions {
  allowUnspecifiedReleaseType: boolean;
}
export interface ReleaseEditionProof {
  partialCreditTrackCount: number;
}

const primaryRoles = new Set(["artist", "artist credit", "main artist"]);
const guestRoles = new Set(["featured", "featured artist", "featuring", "guest"]);
const artistProviders = new Set(["musicbrainz", "discogs", "monochrome", "spotify", "youtube-music", "bandcamp"]);
const guestJoin = /^(?:feat(?:uring)?|ft)\.?$/;
const mbid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

function agrees(result: MatchingTextAgreement): boolean {
  return result === "canonical" || result === "accent-folded";
}

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function creditRole(value: string, allowDiscogsMain: boolean): string {
  const role = canonicalMatchingText(value);
  if (primaryRoles.has(role) || (allowDiscogsMain && role === "main")) return "artist";
  if (guestRoles.has(role)) return "guest";
  return role;
}

function rolesForCredits(credits: readonly Credit[], allowDiscogsMain: boolean): string[] {
  return credits.map((credit, index) => {
    const role = creditRole(credit.role, allowDiscogsMain);
    const previousJoin = canonicalMatchingText(credits[index - 1]?.joinPhrase);
    return role === "artist" && guestJoin.test(previousJoin) ? "guest" : role;
  });
}

function danglingJoin(credits: readonly Credit[]): boolean {
  return !!canonicalMatchingText(credits[credits.length - 1]?.joinPhrase);
}

function compareCredit(a: Credit, b: Credit): boolean {
  if (!canonicalMatchingText(a.name) || !canonicalMatchingText(b.name)) return false;
  if (a.artist && b.artist && a.artist.provider === b.artist.provider) {
    return a.artist.provider === "musicbrainz"
      ? a.artist.id.toLowerCase() === b.artist.id.toLowerCase()
      : a.artist.id === b.artist.id;
  }
  return agrees(compareArtistNames(a.name, b.name));
}

function conflictingCreditIds(a: Credit, b: Credit): boolean {
  return !!a.artist && !!b.artist && a.artist.provider === b.artist.provider
    && agrees(compareArtistNames(a.name, b.name)) && !compareCredit(a, b);
}

function sameCredits(left: readonly Credit[], right: readonly Credit[], leftRoles: readonly string[], rightRoles: readonly string[]): boolean {
  if (!left.length || left.length !== right.length || danglingJoin(left) || danglingJoin(right)) return false;
  const matched = new Set<number>();
  for (const [index, credit] of left.entries()) {
    const matches = right.flatMap((other, otherIndex) =>
      leftRoles[index] === rightRoles[otherIndex] && compareCredit(credit, other) ? [otherIndex] : [],
    );
    if (matches.length !== 1 || matched.has(matches[0])) return false;
    matched.add(matches[0]);
  }
  return true;
}

function conflictingMbids(a: unknown, b: unknown): boolean {
  return typeof a === "string" && typeof b === "string" && mbid.test(a) && mbid.test(b) && a.toLowerCase() !== b.toLowerCase();
}

const releaseBuckets = new WeakMap<ArtistReleaseRef, ReleaseEditionBucket | null>();
export function releaseEditionBucket(release: ArtistReleaseRef, options: ReleaseEditionOptions): ReleaseEditionBucket | null {
  // Cache normalized metadata only. The current option decides whether an
  // unspecified type is eligible even when the release object is unchanged.
  if (!releaseBuckets.has(release)) {
    const type = canonicalMatchingText(release.primaryType);
    const title = accentFoldMatchingText(canonicalMatchingText(release.title));
    releaseBuckets.set(release, title && (type === "album" || type === "ep" || type === "single" || type === "")
      ? { title, type } : null);
  }
  const bucket = releaseBuckets.get(release);
  return bucket && (bucket.type || options.allowUnspecifiedReleaseType) ? bucket : null;
}

/** Yield only type-compatible pairs in the order the releases were supplied. */
export function* releaseEditionCandidatePairs(items: readonly ArtistReleaseRef[], options: ReleaseEditionOptions): Generator<ReleaseEditionPair> {
  type PositionedRelease = { item: ArtistReleaseRef; index: number };
  type TitleBucket = { all: ArtistReleaseRef[]; byType: Map<ReleaseEditionType, PositionedRelease[]> };
  const byTitle = new Map<string, TitleBucket>();
  for (const [index, item] of items.entries()) {
    const bucket = releaseEditionBucket(item, options);
    if (!bucket) continue;
    const group: TitleBucket = byTitle.get(bucket.title) ?? { all: [], byType: new Map() };
    const sameType = group.byType.get(bucket.type) ?? [];
    if (bucket.type === "") {
      for (const peer of group.all) yield [peer, item];
    } else {
      let sameTypeIndex = 0;
      for (const peer of group.byType.get("") ?? []) {
        while (sameTypeIndex < sameType.length && sameType[sameTypeIndex].index < peer.index) {
          yield [sameType[sameTypeIndex++].item, item];
        }
        yield [peer.item, item];
      }
      for (; sameTypeIndex < sameType.length; sameTypeIndex++) yield [sameType[sameTypeIndex].item, item];
    }
    sameType.push({ item, index });
    group.byType.set(bucket.type, sameType);
    group.all.push(item);
    byTitle.set(bucket.title, group);
  }
}

function allowsDiscogsMain(release: ArtistReleaseRef, options: ReleaseEditionOptions): boolean {
  return options.allowUnspecifiedReleaseType && release.release.provider === "discogs";
}

/** A candidate gate only. It does not establish identity. */
export function possibleReleaseEdition(a: ArtistReleaseRef, b: ArtistReleaseRef, options: ReleaseEditionOptions): boolean {
  const left = releaseEditionBucket(a, options);
  const right = releaseEditionBucket(b, options);
  if ((a.release.provider === b.release.provider
      && (a.release.id === b.release.id || a.release.provider === "musicbrainz"))
    || !left || !right || !agrees(compareRecordingTitles(a.title, b.title))
    || (left.type !== "" && right.type !== "" && left.type !== right.type)
    || conflictingMbids(a.releaseGroupId, b.releaseGroupId)
    || (a.trackCount != null && b.trackCount != null && a.trackCount !== b.trackCount)
    || (a.trackCount != null && a.trackCount < 2) || (b.trackCount != null && b.trackCount < 2)) return false;
  const leftRoles = rolesForCredits(a.credits, allowsDiscogsMain(a, options));
  const rightRoles = rolesForCredits(b.credits, allowsDiscogsMain(b, options));
  return leftRoles.every(role => role === "artist") && rightRoles.every(role => role === "artist")
    && sameCredits(a.credits, b.credits, leftRoles, rightRoles);
}

/** Keep an unspecified release from joining incompatible declared types through successive proofs. */
export function filterConflictingReleaseEditionPairs(
  pairs: readonly ReleaseEditionPair[],
  options: ReleaseEditionOptions,
  identityGroups: readonly (readonly ArtistReleaseRef[])[] = [],
): readonly ReleaseEditionPair[] {
  const unspecified = (release: ArtistReleaseRef) => canonicalMatchingText(release.primaryType) === "";
  if (!options.allowUnspecifiedReleaseType || !pairs.some(pair => pair.some(unspecified))) return pairs;

  type Node = { type: string; peers: Set<Node> };
  const byUrl = new Map<string, Node>();
  function node(release: ArtistReleaseRef): Node {
    const result = byUrl.get(release.sourceUrl) ?? {
      type: canonicalMatchingText(release.primaryType), peers: new Set<Node>(),
    };
    byUrl.set(release.sourceUrl, result);
    return result;
  }
  function connect(a: ArtistReleaseRef, b: ArtistReleaseRef) {
    const left = node(a), right = node(b);
    left.peers.add(right);
    right.peers.add(left);
  }
  for (const [a, b] of pairs) connect(a, b);
  for (const group of identityGroups) {
    const anchor = group.find(release => byUrl.has(release.sourceUrl));
    if (anchor) for (const release of group) if (release !== anchor) connect(anchor, release);
  }
  const visited = new Set<Node>();
  const conflicting = new Set<Node>();
  for (const start of byUrl.values()) {
    if (visited.has(start)) continue;
    const component = [start];
    const knownTypes = new Set<string>();
    visited.add(start);
    for (let i = 0; i < component.length; i++) {
      const current = component[i];
      if (current.type) knownTypes.add(current.type);
      for (const peer of current.peers) {
        if (visited.has(peer)) continue;
        visited.add(peer);
        component.push(peer);
      }
    }
    if (knownTypes.size > 1) for (const item of component) conflicting.add(item);
  }
  return pairs.filter(pair => !pair.some(unspecified) || !conflicting.has(byUrl.get(pair[0].sourceUrl)!));
}

function typedArtist(value: unknown): ArtistRef | null {
  const { provider, id } = object(value);
  return typeof provider === "string" && artistProviders.has(provider) && typeof id === "string" && id.trim()
    ? { provider: provider as ArtistRef["provider"], id }
    : null;
}

function readTrackCredits(raw: unknown): Credit[] | null {
  if (!Array.isArray(raw) || !raw.length) return null;
  return raw.map(value => {
    const row = object(value);
    return {
      name: typeof row.name === "string" ? row.name : "",
      artist: typedArtist(row.artist ?? row),
      role: typeof row.role === "string" && row.role.trim() ? row.role : "artist",
      joinPhrase: typeof row.joinPhrase === "string" ? row.joinPhrase : null,
    };
  });
}

function trackCredits(track: Track): Credit[] | null {
  const provenance = object(track.provenance);
  return readTrackCredits(provenance.artistCredits ?? object(provenance.catalog).artists);
}

function occurrenceCredits(track: Track): Credit[] | null {
  const provenance = object(track.provenance);
  return provenance.catalogProvider === "musicbrainz" ? readTrackCredits(provenance.releaseTrackArtistCredits) : null;
}

function flatCreditMatches(artist: string, credits: readonly Credit[], roles: readonly string[]): boolean {
  if (credits.some(credit => !canonicalMatchingText(credit.name)) || danglingJoin(credits)) return false;
  // Only interpret join phrases when the other provider supplies every credit.
  const display = credits.map((credit, index) =>
    credit.name + (index < credits.length - 1 ? credit.joinPhrase || ", " : ""),
  ).join("");
  if (roles.some((role, index) => role !== "artist"
    && (role !== "guest" || !guestJoin.test(canonicalMatchingText(credits[index - 1]?.joinPhrase))))) return false;
  if (agrees(compareArtistNames(artist, display))) return true;
  return roles.every(role => role === "artist") && [", ", " & ", " and "].some(join =>
    agrees(compareArtistNames(artist, credits.map(credit => credit.name).join(join))),
  );
}

function sameTrackArtists(
  a: Track, b: Track, left: Credit[] | null, right: Credit[] | null, leftDiscogsMain: boolean, rightDiscogsMain: boolean,
): boolean {
  const leftRoles = left ? rolesForCredits(left, leftDiscogsMain) : [];
  const rightRoles = right ? rolesForCredits(right, rightDiscogsMain) : [];
  if (left && right) return sameCredits(left, right, leftRoles, rightRoles);
  if (left) return flatCreditMatches(b.artist, left, leftRoles);
  if (right) return flatCreditMatches(a.artist, right, rightRoles);
  return agrees(compareArtistNames(a.artist, b.artist));
}

function comparisonTitle(title: string) {
  const suffix = title.match(/^(.+?)\s+\((?:feat|ft)\.\s+([^()]{1,160})\)\s*$/iu);
  if (!suffix) return { title, guests: [] };
  const guests = suffix[2].split(/\s*(?:,|\s&\s)\s*/u);
  if (guests.length > 4 || guests.some(name => !/^[\p{L}\p{M}\p{N} .’'-]{1,60}$/u.test(name)
    || !/[\p{L}\p{N}]/u.test(name) || /\s-\s/u.test(name))) return { title, guests: [] };
  return { title: suffix[1], guests };
}

function editionTrackGuests(
  track: Track, credits: Credit[] | null, albumPrimary: Credit, discogsMain: boolean, guests: readonly string[],
): Credit[] | null {
  const participants = credits ?? [{ name: track.artist, role: "artist" }];
  const roles = rolesForCredits(participants, discogsMain);
  const [primary, ...others] = participants;
  if (roles[0] !== "artist" || !compareCredit(primary, albumPrimary) || danglingJoin(participants)
    || roles.some(role => role !== "artist" && role !== "guest")) return null;
  if (canonicalMatchingText(track.artist) && !agrees(compareArtistNames(track.artist, primary.name))
    && !flatCreditMatches(track.artist, participants, roles)) return null;
  if (others.some((credit, index) => !canonicalMatchingText(credit.name)
    || compareCredit(credit, primary) || others.slice(0, index).some(prior =>
      compareCredit(credit, prior) || agrees(compareArtistNames(credit.name, prior.name))))) return null;
  for (const name of guests) {
    if (agrees(compareArtistNames(name, primary.name))) return null;
    if (!others.some(credit => agrees(compareArtistNames(name, credit.name)))) others.push({ name, role: "guest" });
  }
  return others;
}

function guestCreditRelation(left: readonly Credit[], right: readonly Credit[]): "agree" | "subset" | "conflict" {
  // Compare billed participants by identity. Secondary artist and guest roles
  // are often represented differently in occurrence credits and title suffixes.
  const unmatched = new Set(right.map((_, index) => index));
  let leftRemaining = 0;
  for (const credit of left) {
    if (right.some(other => conflictingCreditIds(credit, other))) return "conflict";
    const matches = right.flatMap((other, index) => compareCredit(credit, other) ? [index] : []);
    if (matches.length > 1 || (matches.length && !unmatched.delete(matches[0]))) return "conflict";
    if (!matches.length) leftRemaining++;
  }
  if (leftRemaining && unmatched.size) return "conflict";
  return leftRemaining || unmatched.size ? "subset" : "agree";
}

function trackRecordingIds(track: Track): string[] {
  const provenance = object(track.provenance);
  return [
    track.provider === "musicbrainz" ? track.providerId : null,
    provenance.recordingId,
    object(provenance.catalog).recordingId,
    object(provenance.remoteCatalog).recordingId,
  ].filter((id): id is string => typeof id === "string" && mbid.test(id));
}

function compatibleRecordings(a: Track, b: Track): boolean {
  const isrcA = normalizeRecordingIsrc(a.isrc), isrcB = normalizeRecordingIsrc(b.isrc);
  if (isrcA && isrcB && isrcA !== isrcB) return false;
  const ids = new Set([...trackRecordingIds(a), ...trackRecordingIds(b)].map(id => id.toLowerCase()));
  return ids.size <= 1;
}

/** Complete, ordered track lists corroborate an edition. */
export function releaseEditionProof(
  a: ArtistReleaseRef, left: readonly Track[], b: ArtistReleaseRef, right: readonly Track[], options: ReleaseEditionOptions,
): ReleaseEditionProof | null {
  if (!possibleReleaseEdition(a, b, options) || left.length < 2 || left.length !== right.length
    || (a.trackCount != null && a.trackCount !== left.length)
    || (b.trackCount != null && b.trackCount !== right.length)
    || completeLibraryAlbumTrackCount([...left], a.trackCount) !== left.length
    || completeLibraryAlbumTrackCount([...right], b.trackCount) !== right.length) return null;
  const leftDiscogsMain = allowsDiscogsMain(a, options), rightDiscogsMain = allowsDiscogsMain(b, options);
  const typeA = releaseEditionBucket(a, options)?.type, typeB = releaseEditionBucket(b, options)?.type;
  const mayUseAlbumCredits = left.length >= 4 && a.credits.length === 1 && b.credits.length === 1
    && (typeA === "album" || typeB === "album")
    && (typeA === "album" || (typeA === "" && canonicalMatchingText(a.format) === "album"))
    && (typeB === "album" || (typeB === "" && canonicalMatchingText(b.format) === "album"));
  const rows = [];
  let exact = true;
  for (const [index, track] of left.entries()) {
    const other = right[index];
    const duration = track.durationSeconds, otherDuration = other.durationSeconds;
    if (!(compatibleRecordings(track, other)
      && canonicalMatchingText(track.version) === canonicalMatchingText(other.version)
      && (track.discNumber ?? 1) === (other.discNumber ?? 1)
      && (track.trackNumber ?? index + 1) === (other.trackNumber ?? index + 1)
      && typeof duration === "number" && Number.isFinite(duration) && duration > 0
      && typeof otherDuration === "number" && Number.isFinite(otherDuration) && otherDuration > 0
      && Math.abs(duration - otherDuration) <= 2)) return null;
    const creditsA = trackCredits(track);
    const creditsB = trackCredits(other);
    const matches = agrees(compareRecordingTitles(track.title, other.title))
      && sameTrackArtists(track, other, creditsA, creditsB, leftDiscogsMain, rightDiscogsMain);
    if (!matches && !mayUseAlbumCredits) return null;
    exact &&= matches;
    if (mayUseAlbumCredits) rows.push({ track, other, creditsA, creditsB });
  }
  if (exact) return { partialCreditTrackCount: 0 };

  let partialCreditTrackCount = 0;
  for (const { track, other, creditsA: recordingA, creditsB: recordingB } of rows) {
    const creditsA = occurrenceCredits(track) ?? recordingA;
    const creditsB = occurrenceCredits(other) ?? recordingB;
    const titleA = comparisonTitle(track.title), titleB = comparisonTitle(other.title);
    if (!agrees(compareRecordingTitles(titleA.title, titleB.title))) return null;
    const primaryA = creditsA?.[0] ?? { name: track.artist, role: "artist" };
    const primaryB = creditsB?.[0] ?? { name: other.artist, role: "artist" };
    if (!compareCredit(primaryA, primaryB)) return null;
    const guestsA = editionTrackGuests(track, creditsA, a.credits[0], leftDiscogsMain, titleA.guests);
    const guestsB = editionTrackGuests(other, creditsB, b.credits[0], rightDiscogsMain, titleB.guests);
    if (!guestsA || !guestsB) return null;
    const relation = guestCreditRelation(guestsA, guestsB);
    if (relation === "conflict") return null;
    if (relation === "subset" && ++partialCreditTrackCount > Math.floor(left.length / 2)) return null;
  }
  return { partialCreditTrackCount };
}

export function sameReleaseEdition(
  a: ArtistReleaseRef, left: readonly Track[], b: ArtistReleaseRef, right: readonly Track[], options: ReleaseEditionOptions,
): boolean {
  return releaseEditionProof(a, left, b, right, options) !== null;
}
