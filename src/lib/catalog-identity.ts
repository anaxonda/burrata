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
  recording?: RecordingEvidence;
  track?: { duration?: number; version?: string };
  entity?: { provider: string; id: string };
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
      if (match && kind === match[1].replace(/^releases?$/, "album").replace(/s$/, "")) return `tidal:${kind}:${match[2]}`;
    }
    if (host === "discogs.com" && id && /^\d+(?:-|$)/.test(id)) {
      if (kind === "artist" && type === "artist") return `discogs:artist:${id.split("-")[0]}`;
      if (kind === "album" && ["release", "master"].includes(type)) return `discogs:${type}:${id.split("-")[0]}`;
    }
    // Exact URLs serve same-type duplicates from other providers, regardless of tracking parameters.
    if (host === "soundcloud.com" && !["search", "discover", "stream"].includes(type)) {
      const parts = path.slice(1).split("/");
      if (kind === "profile" && parts.length === 1 && type) return `${host}${path}`;
      if (kind === "playlist" && parts.length === 3 && id === "sets") return `${host}${path}`;
      if (["track", "set"].includes(kind) && parts.length === 2 && id && id !== "sets") return `${host}${path}`;
    }
    if (host.endsWith(".bandcamp.com") && host !== "daily.bandcamp.com") {
      if (kind === "artist" && (!path || path === "/music")) return host;
      if (kind === "album" && type === "album" && id || kind === "track" && type === "track" && id) return `${host}${path}`;
    }
  } catch { /* ignore malformed metadata */ }
}

function strongKeys(identity: CatalogIdentity): string[] {
  const aliases = (identity.links ?? []).flatMap(link => urlKey(link, identity.kind) ?? []);
  if (identity.kind === "album" && identity.releaseGroupId && mbid.test(identity.releaseGroupId)) {
    aliases.push(`musicbrainz:release-group:${identity.releaseGroupId.toLowerCase()}`);
  }
  return [identity.key, ...aliases].map(value => `${identity.kind}:${value}`);
}

function sameRecording(left: RecordingEvidence, right: RecordingEvidence): boolean {
  return left.isrc === right.isrc && left.title === right.title && left.artist === right.artist && Math.abs(left.duration - right.duration) <= 2;
}

function compatible(left: CatalogIdentity, right: CatalogIdentity): boolean {
  if (left.kind !== right.kind) return false;
  if (left.entity && right.entity && left.entity.provider === right.entity.provider && left.entity.id !== right.entity.id) return false;
  if (left.recording && right.recording && !sameRecording(left.recording, right.recording)) return false;
  const a = left.track;
  const b = right.track;
  if (a?.version && b?.version && a.version !== b.version) return false;
  return a?.duration === undefined || b?.duration === undefined || Math.abs(a.duration - b.duration) <= 2;
}

export function groupCatalogItems<T>(rows: readonly T[], identify: (row: T) => CatalogIdentity): CatalogGroup<T>[] {
  const identities = rows.map(identify);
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
  function join(a: number, b: number, requireRecording: boolean): void {
    a = root(a);
    b = root(b);
    if (a === b || !members[a].every(left =>
      members[b].every(right => compatible(identities[left], identities[right])))) return;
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
    for (const key of new Set(strongKeys(identity))) indexMatch(index, key, byIdentity, false);
  }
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
}

export function releaseCatalogIdentity(item: ReleaseIdentityInput): CatalogIdentity {
  return { key: urlKey(item.sourceUrl, "album") ?? `${item.release.provider}:album:${item.release.id}`, kind: "album", links: [item.sourceUrl, ...(item.identityLinks ?? [])], releaseGroupId: item.releaseGroupId };
}

interface SearchIdentityInput {
  id: string;
  kind: string;
  sourceId: string;
  url?: string | null;
  data?: unknown;
  identityLinks?: readonly string[];
  track?: { title?: string | null; artist?: string | null; version?: string | null; sourceUrl?: string | null; durationSeconds?: number | null; isrc?: string | null } | null;
}

function stringLinks(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((link): link is string => typeof link === "string") : [];
}

export function searchCatalogIdentity(row: SearchIdentityInput): CatalogIdentity {
  const key = row.kind === "album" ? urlKey(row.url, row.kind) ?? `${row.sourceId}:${row.kind}:${row.id}` : `${row.sourceId}:${row.kind}:${row.id}`;
  const identity: CatalogIdentity = { kind: row.kind, key };
  const canonicalUrl = urlKey(row.url, row.kind);
  if (["artist", "channel", "profile"].includes(row.kind) && canonicalUrl) {
    const provider = canonicalUrl.split(":", 1)[0];
    identity.entity = { provider, id: canonicalUrl };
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
    const isrc = track.isrc?.replaceAll("-", "").toUpperCase();
    const title = normalizedText(track.title);
    const artist = normalizedText(track.artist);
    if (isrc && /^[A-Z]{2}[A-Z\d]{3}\d{7}$/.test(isrc) && title && artist && typeof duration === "number" && Number.isFinite(duration) && duration > 0) {
      identity.recording = { isrc, title: `${title}\0${normalizedText(track.version)}`, artist, duration };
    }
  }
  return identity;
}
