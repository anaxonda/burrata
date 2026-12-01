import type { ArtistReleaseRef } from "./artist-types";
import type { LocalAsset, Track } from "./types";

export const OWNERSHIP_PAGE_LIMIT = 500;

type OwnershipCall = <T>(command: string, args: Record<string, unknown>) => Promise<T>;

interface OwnershipTrack {
  kind: "track";
  title: string;
  artists: string[];
  durationSeconds: number | null;
  isrc: string | null;
  recordingMbids: string[];
  providerRefs: { provider: string; id: string }[];
}

type Decision =
  | { status: "owned"; localAssetId: string; copies: number }
  | { status: "notOwned" | "ambiguous" };

type TrackDecision = Decision & { kind: "track" };

const mbid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const encoder = new TextEncoder();
const bounded = (value: string, max: number) => encoder.encode(value).length <= max;
const object = (value: unknown) => value && typeof value === "object" ? value as Record<string, unknown> : {};

function ownershipTrack(track: Track): OwnershipTrack | null {
  if (track.playbackRange || track.provider === "chapter") return null;
  const provenance = object(track.provenance);
  if (provenance.automaticExcerpt || provenance.chapter) return null;
  const catalog = object(provenance.catalog);
  const recordingId = track.provider === "musicbrainz" ? track.providerId
    : catalog.provider === "musicbrainz" && catalog.verified === true ? catalog.recordingId : null;
  const reference = track.provider && track.providerId && bounded(track.provider, 64) && bounded(track.providerId, 1024)
    ? [{ provider: track.provider, id: track.providerId }] : [];
  const title = track.version && !track.title.toLowerCase().includes(track.version.toLowerCase())
    ? `${track.title} (${track.version})` : track.title;
  if (!bounded(title, 4096) || !bounded(track.artist, 1024)) return null;
  return {
    kind: "track",
    title,
    artists: track.artist ? [track.artist] : [],
    durationSeconds: typeof track.durationSeconds === "number" && Number.isFinite(track.durationSeconds) && track.durationSeconds > 0
      ? track.durationSeconds : null,
    isrc: track.isrc && bounded(track.isrc, 32) ? track.isrc : null,
    recordingMbids: typeof recordingId === "string" && mbid.test(recordingId) ? [recordingId] : [],
    providerRefs: reference,
  };
}

/** A thin release card can prove ownership by exact recording IDs without an extra provider read. */
export function releaseRecordingIdentities(release: ArtistReleaseRef): Track[] {
  if (!release.trackCount || release.tracks.length !== release.trackCount) return [];
  const tracks: Track[] = [];
  for (const row of release.tracks) {
    const match = /^https:\/\/musicbrainz\.org\/recording\/([^/?#]+)\/?$/i.exec(row.sourceUrl);
    if (!match || !mbid.test(match[1])) return [];
    tracks.push({
      id: `musicbrainz:${match[1]}`, provider: "musicbrainz", providerId: match[1],
      sourceUrl: row.sourceUrl, title: row.title, artist: "", favorite: false, provenance: {},
    });
  }
  return tracks;
}

function pages<T>(items: readonly T[]): T[][] {
  const groups: T[][] = [];
  for (let start = 0; start < items.length; start += OWNERSHIP_PAGE_LIMIT) {
    groups.push(items.slice(start, start + OWNERSHIP_PAGE_LIMIT));
  }
  return groups;
}

/** Each mounted view shares in-flight requests and can invalidate on library changes. */
export function createOwnershipCache(call: OwnershipCall) {
  const cache = new Map<string, Promise<Decision | undefined>>();
  return {
    clear: () => cache.clear(),
    async read(tracks: readonly Track[]): Promise<Array<Decision | undefined>> {
      const requests = tracks.map(ownershipTrack);
      const missing = new Map<string, OwnershipTrack>();
      const keys = requests.map(item => {
        if (!item) return null;
        const key = JSON.stringify(item);
        if (!cache.has(key)) missing.set(key, item);
        return key;
      });
      for (const page of pages([...missing])) {
        const results = Promise.resolve().then(() => call<TrackDecision[]>("local_ownership", { items: page.map(([, item]) => item) }));
        page.forEach(([key], index) => {
          const decision = results.then(rows => rows[index]?.kind === "track" ? rows[index] : undefined).catch(() => {
            if (cache.get(key) === decision) cache.delete(key);
            return undefined;
          });
          cache.set(key, decision);
        });
      }
      const decisions = keys.map(key => key ? cache.get(key) : undefined);
      while (cache.size > 3 * OWNERSHIP_PAGE_LIMIT) cache.delete(cache.keys().next().value!);
      return Promise.all(decisions);
    },
  };
}

export function ownedTrackIds(tracks: readonly Track[], results: readonly (Decision | undefined)[]) {
  return new Set(tracks.flatMap((track, index) => results[index]?.status === "owned" ? [track.id] : []));
}

export async function readOwnedLocalCopies(call: OwnershipCall, decisions: readonly (Decision | undefined)[]) {
  const assetIds = [...new Set(decisions.flatMap(item => item?.status === "owned" ? [item.localAssetId] : []))];
  const assets: LocalAsset[] = [];
  for (const group of pages(assetIds)) {
    const result = await call<LocalAsset[]>("list_assets_by_ids", { assetIds: group });
    if (Array.isArray(result)) assets.push(...result);
  }
  const byId = new Map(assets.map(asset => [asset.id, asset]));
  return assetIds.flatMap(id => {
    const asset = byId.get(id);
    return asset ? [{ ...asset.track, assetId: asset.id, localPath: asset.path, localAvailability: "available" }] : [];
  });
}

export async function partitionAlbumDownload(call: OwnershipCall, tracks: readonly Track[]) {
  const indexed = tracks.flatMap((track, index) => {
    const item = ownershipTrack(track);
    return item ? [{ index, item }] : [];
  });
  const ownedIndices = new Set<number>();
  for (const page of pages(indexed)) {
    const skips = await call<Array<{ itemIndex: number; trackIndex?: number }>>("filter_owned_for_download", {
      items: page.map(({ item }) => item),
    });
    if (!Array.isArray(skips)) throw new Error("Invalid ownership preflight response");
    for (const skip of skips) {
      if (skip.trackIndex === undefined && Number.isInteger(skip.itemIndex) && page[skip.itemIndex]) {
        ownedIndices.add(page[skip.itemIndex].index);
      }
    }
  }
  return {
    remaining: tracks.filter((_, index) => !ownedIndices.has(index)),
    owned: tracks.filter((_, index) => ownedIndices.has(index)),
  };
}
