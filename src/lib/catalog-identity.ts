import { normalizeRecordingIsrc } from "./recording-information";

interface RecordingEvidence {
  isrc: string;
  title: string;
  artist: string;
  duration: number;
}

export interface CatalogIdentity {
  key: string;
  kind: string;
  links?: readonly string[];
  releaseGroupId?: string | null;
  editionProofKeys?: readonly string[];
  recording?: RecordingEvidence;
  track?: { duration?: number; version?: string };
  entity?: { provider: string; id: string };
  canonicalEntityKey?: string;
  /** Artists the person unlinked from this one: never one card with them, whatever else links them. */
  apart?: readonly string[];
}

export interface CatalogGroup<T> {
  key: string;
  items: T[];
}

const mbid = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i;

function normalizedText(value: unknown) {
  return typeof value === "string" ? value.normalize("NFC").trim().replace(/\s+/g, " ").toLowerCase() : "";
}

/** Keys refer to the entity identified by a provider URL. Keep channels, recordings and releases typed. */
function urlKey(value: unknown, kind: string): string | undefined {
  if (typeof value !== "string") return;
  try {
    const url = new URL(value);
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || url.port) return;
    const host = url.hostname.replace(/^www\./, "");
    const path = url.pathname.replace(/\/+$/, "").replace(/^\/intl-[a-z]{2}(?:-[a-z]{2})?(?=\/)/i, "");
    const [type, id] = path.slice(1).split("/");
    if (host === "musicbrainz.org" && id && mbid.test(id)
      && ((kind === "album" && ["release", "release-group"].includes(type)) || (kind === "track" && type === "recording") || (kind === "artist" && type === "artist"))) {
      return `musicbrainz:${type}:${id.toLowerCase()}`;
    }
    if (host === "open.spotify.com" && type === (kind === "profile" ? "user" : kind) && /^[A-Za-z\d]{1,64}$/.test(id ?? "")) return `spotify:${type}:${id}`;
    if (host === "deezer.com") {
      const match = path.match(/^\/(?:[a-z]{2}\/)?(artist|album|track|playlist)\/(\d+)$/);
      if (match && match[1] === kind) return `deezer:${kind}:${match[2]}`;
    }
    if (host === "youtube.com" || host === "music.youtube.com" || host === "youtu.be") {
      if (["track", "video"].includes(kind)) {
        const videoId = host === "youtu.be" ? type : path === "/watch" ? url.searchParams.get("v") : null;
        if (videoId && /^[\w-]{11}$/.test(videoId)) return `youtube:video:${videoId}`;
      }
      if (type === "channel" && /^UC[\w-]{22}$/.test(id ?? "")
        && (kind === "channel" || (kind === "artist" && host === "music.youtube.com"))) return `youtube:channel:${id}`;
      if (kind === "album" && host === "music.youtube.com" && type === "browse" && /^(?:MPREb|OLAK5uy_)[\w-]+$/.test(id ?? "")) return `youtube-music:album:${id}`;
      if (kind === "playlist" && path === "/playlist") {
        const playlist = url.searchParams.get("list");
        if (playlist && /^[\w-]+$/.test(playlist)) return `youtube:playlist:${playlist}`;
      }
    }
    if (host === "tidal.com" || host === "listen.tidal.com" || host === "tracks.monochrome.st" || host === "monochrome.tf" || host === "monochrome.samidy.com") {
      const match = path.match(/^\/(?:browse\/)?(artist|artists|album|albums|release|releases|track|tracks|playlist|playlists)\/([\w-]+)$/);
      if (match && kind === match[1].replace(/^releases?$/, "album").replace(/s$/, "")) return `${host === "tidal.com" || host === "listen.tidal.com" ? "tidal" : "monochrome"}:${kind}:${match[2]}`;
    }
    if (host === "discogs.com" && id && /^\d+(?:-|$)/.test(id)) {
      if (kind === "artist" && type === "artist") return `discogs:artist:${id.split("-")[0]}`;
      if (kind === "album" && ["release", "master"].includes(type)) return `discogs:${type}:${id.split("-")[0]}`;
    }
    // Exact URLs serve same-type duplicates from other providers, regardless of tracking parameters.
    if (host === "soundcloud.com" && !["search", "discover", "stream"].includes(type)) {
      const parts = path.slice(1).split("/");
      if (["profile", "artist"].includes(kind) && parts.length === 1 && type) return `${host}${path}`;
      if (kind === "playlist" && parts.length === 3 && id === "sets") return `${host}${path}`;
      if (["track", "set"].includes(kind) && parts.length === 2 && id && id !== "sets") return `${host}${path}`;
    }
    if (host.endsWith(".bandcamp.com") && host !== "daily.bandcamp.com") {
      if (kind === "artist" && (!path || path === "/music")) return host;
      if ((kind === "album" && type === "album" || kind === "track" && type === "track") && id && path.slice(1).split("/").length === 2) return `${host}${path}`;
    }
  } catch { /* ignore malformed metadata */ }
}

/** The key under which `apart` names another artist. */
export function artistApartKey(url: string): string | undefined {
  const key = urlKey(url, "artist");
  return key ? `artist:${key}` : undefined;
}

const indexedKeys = new WeakMap<CatalogIdentity, string[]>();
function strongKeys(identity: CatalogIdentity): string[] {
  const cached = indexedKeys.get(identity);
  if (cached) return cached;
  const aliases = (identity.links ?? []).flatMap(link => urlKey(link, identity.kind) ?? []);
  if (identity.kind === "album" && identity.releaseGroupId && mbid.test(identity.releaseGroupId)) {
    aliases.push(`musicbrainz:release-group:${identity.releaseGroupId.toLowerCase()}`);
  }
  const keys = [identity.key, ...aliases].map(value => `${identity.kind}:${value}`);
  if (identity.kind !== "album") for (const key of identity.editionProofKeys ?? []) keys.push(`edition-proof:${key}`);
  indexedKeys.set(identity, keys);
  return keys;
}

function sameRecording(left: RecordingEvidence, right: RecordingEvidence): boolean {
  return left.isrc === right.isrc && left.title === right.title && left.artist === right.artist && Math.abs(left.duration - right.duration) <= 2;
}

function musicBrainzReleaseGroupKey(identity: CatalogIdentity): string | null {
  return identity.releaseGroupId && mbid.test(identity.releaseGroupId)
    ? `musicbrainz:release-group:${identity.releaseGroupId.toLowerCase()}`
    : identity.key.startsWith("musicbrainz:release-group:") ? identity.key : null;
}

function musicBrainzAlbumAnchor(identity: CatalogIdentity): string | null {
  return identity.kind === "album" && identity.entity?.provider === "musicbrainz"
    ? musicBrainzReleaseGroupKey(identity) ?? identity.key
    : null;
}

function contestedAlbumTargets(identities: readonly CatalogIdentity[]): Set<string> {
  const claims = new Map<string, string>();
  const contested = new Set<string>();
  for (const identity of identities) {
    const anchor = musicBrainzAlbumAnchor(identity);
    if (!anchor) continue;
    for (const key of strongKeys(identity)) {
      if (key.startsWith("album:musicbrainz:")) continue;
      const owner = claims.get(key);
      if (owner && owner !== anchor) contested.add(key);
      else claims.set(key, anchor);
    }
  }
  return contested;
}

type AlbumProofPair = readonly [number, number];

/** Evaluate proof bridges after explicit links have established their album groups. */
function uncontestedAlbumProofs(pairs: readonly AlbumProofPair[], anchors: ReadonlyMap<number, string>): AlbumProofPair[] {
  const unanchoredPeers = new Map<number, Set<number>>();
  const candidateAnchors = new Map<number, Set<string>>();
  for (const [a, b] of pairs) {
    const left = anchors.get(a), right = anchors.get(b);
    if (!left && !right) {
      const leftPeers = unanchoredPeers.get(a) ?? new Set<number>();
      const rightPeers = unanchoredPeers.get(b) ?? new Set<number>();
      leftPeers.add(b);
      rightPeers.add(a);
      unanchoredPeers.set(a, leftPeers);
      unanchoredPeers.set(b, rightPeers);
    } else if (!left || !right) {
      const unanchored = left ? b : a;
      const anchor = left || right;
      const owners = candidateAnchors.get(unanchored) ?? new Set<string>();
      if (anchor) owners.add(anchor);
      candidateAnchors.set(unanchored, owners);
      if (!unanchoredPeers.has(unanchored)) unanchoredPeers.set(unanchored, new Set());
    }
  }
  const visited = new Set<number>();
  const ambiguous = new Set<number>();
  for (const start of unanchoredPeers.keys()) {
    if (visited.has(start)) continue;
    const component = [start];
    const owners = new Set<string>();
    visited.add(start);
    for (let i = 0; i < component.length; i++) {
      const item = component[i];
      for (const anchor of candidateAnchors.get(item) ?? []) owners.add(anchor);
      for (const peer of unanchoredPeers.get(item) ?? []) {
        if (visited.has(peer)) continue;
        visited.add(peer);
        component.push(peer);
      }
    }
    if (owners.size > 1) for (const item of component) ambiguous.add(item);
  }
  return pairs.filter(([a, b]) => {
    const left = anchors.get(a), right = anchors.get(b);
    if (left && right) return left === right;
    if (left) return !ambiguous.has(b);
    if (right) return !ambiguous.has(a);
    return true;
  });
}

function albumSubtitleProof(identity: CatalogIdentity): string | undefined {
  return identity.editionProofKeys?.find(key => key.startsWith("discography-subtitle:"));
}

function compatible(left: CatalogIdentity, right: CatalogIdentity, artistLinkOwners: ReadonlyMap<string, ReadonlySet<string>>): boolean {
  if (left.kind !== right.kind) return false;
  if (left.apart?.some(key => strongKeys(right).includes(key)) || right.apart?.some(key => strongKeys(left).includes(key))) return false;
  if ((left.kind === "artist" || left.kind === "album")
    && left.entity && right.entity && left.entity.provider === right.entity.provider
    && left.entity.id !== right.entity.id) {
    if (left.kind === "artist") {
      const owners = left.canonicalEntityKey && artistLinkOwners.get(left.canonicalEntityKey);
      const other = right.canonicalEntityKey && artistLinkOwners.get(right.canonicalEntityKey);
      return Boolean(owners && other && [...owners].some(owner => other.has(owner)));
    }
    const subtitleProof = albumSubtitleProof(left);
    if (subtitleProof && subtitleProof === albumSubtitleProof(right)) return true;
    if (left.entity.provider === "discogs"
        && left.key.startsWith("discogs:master:") !== right.key.startsWith("discogs:master:")) {
      return strongKeys(left).includes(`album:${right.key}`) || strongKeys(right).includes(`album:${left.key}`);
    }
    if (left.entity.provider !== "musicbrainz") {
      return left.editionProofKeys?.some(key => right.editionProofKeys?.includes(key)) ?? false;
    }
    const group = musicBrainzReleaseGroupKey(left);
    if (!group || group !== musicBrainzReleaseGroupKey(right)) return false;
  }
  if (left.recording && right.recording && !sameRecording(left.recording, right.recording)) return false;
  const a = left.track;
  const b = right.track;
  if (a?.version && b?.version && a.version !== b.version) return false;
  return a?.duration === undefined || b?.duration === undefined || Math.abs(a.duration - b.duration) <= 2;
}

export function groupCatalogItems<T>(rows: readonly T[], identify: (row: T) => CatalogIdentity): CatalogGroup<T>[] {
  const identities = rows.map(identify);
  const contestedTargets = contestedAlbumTargets(identities);
  const artistLinkOwners = new Map<string, Set<string>>();
  for (const identity of identities) {
    if (identity.kind !== "artist" || identity.entity?.provider !== "musicbrainz") continue;
    for (const link of strongKeys(identity)) {
      const key = link.slice("artist:".length);
      if (!/^(?:spotify:artist:|youtube:channel:)/.test(key)) continue;
      const owners = artistLinkOwners.get(key) ?? new Set<string>();
      owners.add(identity.entity.id);
      artistLinkOwners.set(key, owners);
    }
  }
  const parents = rows.map((_, index) => index);
  const members = rows.map((_, index) => [index]);
  const byIdentity = new Map<string, number[]>();
  const byIsrc = new Map<string, number[]>();

  function root(index: number): number {
    while (index !== parents[index]) {
      parents[index] = parents[parents[index]];
      index = parents[index];
    }
    return index;
  }
  function groupsCompatible(a: number, b: number): boolean {
    return members[a].every(left =>
      members[b].every(right => compatible(identities[left], identities[right], artistLinkOwners)));
  }
  function join(a: number, b: number, requireRecording: boolean): void {
    a = root(a);
    b = root(b);
    if (a === b || !groupsCompatible(a, b)) return;
    // A shared ISRC only adds a match when every grouped row can corroborate it.
    // An exact provider link can still connect rows missing a duration or ISRC.
    if (requireRecording && [...members[a], ...members[b]].some(index => !identities[index].recording)) return;
    const first = Math.min(a, b);
    const second = Math.max(a, b);
    parents[second] = first;
    members[first].push(...members[second]);
    members[second] = [];
  }
  function indexMatch(index: number, key: string, keys: Map<string, number[]>, requireRecording: boolean) {
    const matches = keys.get(key) ?? [];
    for (const previous of new Set(matches.map(root))) join(index, previous, requireRecording);
    matches.push(index);
    keys.set(key, matches);
  }
  for (const [index, identity] of identities.entries()) {
    const ownKey = `album:${identity.key}`;
    for (const key of new Set(strongKeys(identity))) {
      // Retain only the exact provider identity of a target claimed by conflicting
      // MusicBrainz groups. It must not attach through the reverse link either.
      if (identity.kind === "album" && key !== ownKey && (contestedTargets.has(key) || contestedTargets.has(ownKey))) continue;
      indexMatch(index, key, byIdentity, false);
    }
  }
  const byAlbumProof = new Map<string, number[]>();
  const albumAnchors = new Map<number, string>();
  for (const [index, identity] of identities.entries()) {
    if (identity.kind !== "album") continue;
    const group = root(index);
    const anchor = musicBrainzAlbumAnchor(identity);
    if (anchor) albumAnchors.set(group, albumSubtitleProof(identity) ?? anchor);
    if (contestedTargets.has(`album:${identity.key}`)) continue;
    for (const key of identity.editionProofKeys ?? []) {
      const matches = byAlbumProof.get(key) ?? [];
      matches.push(group);
      byAlbumProof.set(key, matches);
    }
  }
  const proofPairs: AlbumProofPair[] = [];
  for (const matches of byAlbumProof.values()) {
    const unique = [...new Set(matches)];
    for (const [i, a] of unique.entries()) {
      for (let j = 0; j < i; j++) {
        const b = unique[j];
        if (groupsCompatible(a, b)) proofPairs.push([a, b]);
      }
    }
  }
  for (const [a, b] of uncontestedAlbumProofs(proofPairs, albumAnchors)) join(a, b, false);
  for (const [index, identity] of identities.entries()) {
    if (identity.recording) indexMatch(index, identity.recording.isrc, byIsrc, true);
  }
  const groups = new Map<number, CatalogGroup<T>>();
  const emittedKeys = new Set<string>();
  for (const [index, row] of rows.entries()) {
    const first = root(index);
    let group = groups.get(first);
    if (!group) {
      const baseKey = identities[first].key;
      const key = emittedKeys.has(baseKey) ? `${baseKey}:variant:${first}` : baseKey;
      emittedKeys.add(key);
      group = { key, items: [] };
      groups.set(first, group);
    }
    group.items.push(row);
  }
  return [...groups.values()];
}

interface ReleaseIdentityInput {
  release: { provider: string; id: string };
  sourceUrl: string;
  identityLinks?: readonly string[];
  releaseGroupId?: string | null;
  editionProofKeys?: readonly string[];
}

export function releaseCatalogIdentity(item: ReleaseIdentityInput): CatalogIdentity {
  const canonicalUrl = urlKey(item.sourceUrl, "album");
  return {
    key: canonicalUrl ?? `${item.release.provider}:album:${item.release.id}`,
    kind: "album",
    entity: { provider: item.release.provider, id: canonicalUrl ?? item.release.id },
    links: [item.sourceUrl, ...(item.identityLinks ?? [])],
    releaseGroupId: item.releaseGroupId,
    editionProofKeys: item.editionProofKeys,
  };
}

interface SearchIdentityInput {
  id: string;
  kind: string;
  sourceId: string;
  url?: string | null;
  data?: unknown;
  identityLinks?: readonly string[];
  track?: { id?: string; title?: string | null; artist?: string | null; version?: string | null; sourceUrl?: string | null; durationSeconds?: number | null; isrc?: string | null } | null;
}

/** Apply persisted locators only when the visible YouTube Music metadata also
 * agrees. A locator is evidence for a recording, not for every upload that
 * happens to reuse its ID in malformed or stale Search data. */
export function verifiedSearchPlaybackLinks<T extends SearchIdentityInput>(rows: readonly T[], mappings: Readonly<Record<string, string>>): Record<string, string> {
  const links: Record<string, string> = {};
  const videosByKey = new Map<string, T[]>();
  for (const row of rows) {
    if (row.kind !== "track" || row.sourceId !== "youtube-music") continue;
    for (const key of new Set([row.url, row.track?.sourceUrl].flatMap(url => urlKey(url, "track") ?? []))) {
      const videos = videosByKey.get(key) ?? [];
      videos.push(row);
      videosByKey.set(key, videos);
    }
  }
  for (const row of rows) {
    const track = row.track;
    const id = mappings[`${row.sourceId}:${row.kind}:${row.id}`];
    if (row.kind !== "track" || row.sourceId === "youtube-music" || !track || !id || !/^[\w-]{11}$/.test(id)) continue;
    const key = `youtube:video:${id}`;
    const videos = videosByKey.get(key) ?? [];
    const matches = (other: SearchIdentityInput) => {
      const target = other.track;
      const duration = track.durationSeconds, otherDuration = target?.durationSeconds;
      return !!target && !!normalizedText(track.title) && !!normalizedText(track.artist)
        && normalizedText(track.title) === normalizedText(target.title)
        && normalizedText(track.artist) === normalizedText(target.artist)
        && normalizedText(track.version) === normalizedText(target.version)
        && typeof duration === "number" && Number.isFinite(duration) && duration > 0
        && typeof otherDuration === "number" && Number.isFinite(otherDuration) && otherDuration > 0
        && Math.abs(duration - otherDuration) <= 2;
    };
    if (videos.length && videos.every(matches)) links[`${row.sourceId}:${row.kind}:${row.id}`] = `https://www.youtube.com/watch?v=${id}`;
  }
  return links;
}

function stringLinks(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((link): link is string => typeof link === "string") : [];
}

export function searchCatalogIdentity(row: SearchIdentityInput): CatalogIdentity {
  const key = row.kind === "album" ? urlKey(row.url, row.kind) ?? `${row.sourceId}:${row.kind}:${row.id}` : `${row.sourceId}:${row.kind}:${row.id}`;
  const identity: CatalogIdentity = { kind: row.kind, key };
  if (row.kind === "artist" || row.kind === "album") {
    identity.entity = { provider: row.sourceId, id: row.kind === "album" ? key : row.id };
    if (row.kind === "artist") identity.canonicalEntityKey = urlKey(row.url, row.kind);
  }
  if (row.sourceId === "soulseek") return identity;
  const data = (row.data ?? {}) as { identityLinks?: unknown; sourceUrl?: unknown; releaseGroupId?: unknown };
  const releaseGroupId = data.releaseGroupId;
  identity.links = [row.url, row.track?.sourceUrl, data.sourceUrl, ...(row.identityLinks ?? []), ...stringLinks(data.identityLinks)]
    .filter((link): link is string => typeof link === "string");
  if (typeof releaseGroupId === "string") identity.releaseGroupId = releaseGroupId;
  const { track } = row;
  const duration = track?.durationSeconds;
  if (track) identity.track = {
    duration: typeof duration === "number" && Number.isFinite(duration) && duration > 0 ? duration : undefined,
    version: normalizedText(track.version),
  };
  if (track && row.kind === "track" && ["musicbrainz", "deezer", "spotify", "monochrome", "youtube-music"].includes(row.sourceId)) {
    const isrc = normalizeRecordingIsrc(track.isrc);
    const title = normalizedText(track.title);
    const artist = normalizedText(track.artist);
    if (isrc && title && artist && typeof duration === "number" && Number.isFinite(duration) && duration > 0) {
      identity.recording = { isrc, title: `${title}\0${normalizedText(track.version)}`, artist, duration };
    }
  }
  return identity;
}
