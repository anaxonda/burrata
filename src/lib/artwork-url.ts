/** Accept only small, credential-free HTTPS artwork URLs from normalized provider DTOs. */
export function safeArtworkUrl(value: unknown): string | null {
  if (typeof value !== "string" || value.length === 0 || value.length > 2048) return null;
  // The server's own cover route for one track (a web guest's only source of covers).
  if (value.startsWith("/v1/assets/artwork/track?track=")) return value;
  try {
    const url = new URL(value);
    if (url.protocol !== "https:" || !url.hostname || url.username || url.password) return null;
    if (url.port && url.port !== "443") return null;
    return value;
  } catch {
    return null;
  }
}

export function safeArtworkUrls(values: readonly unknown[], limit = 8): string[] {
  const cap = Math.max(0, Math.min(8, Math.floor(limit)));
  if (cap === 0) return [];
  const seen = new Set<string>();
  const urls: string[] = [];
  for (const value of values) {
    const url = safeArtworkUrl(value);
    if (!url || seen.has(url)) continue;
    seen.add(url);
    urls.push(url);
    if (urls.length >= cap) break;
  }
  return urls;
}

/**
 * Larger variant of a known provider thumbnail URL, or the input unchanged.
 * Only for large displays; list thumbnails should keep the small URL.
 */
export function highResArtworkUrl(url: string): string {
  const spotify = url.match(/^(https:\/\/i\.scdn\.co\/image\/)ab67616d(?:00001e02|00004851)([0-9a-f]+)$/i);
  if (spotify) return `${spotify[1]}ab67616d0000b273${spotify[2]}`;
  const google = url.match(/^(https:\/\/[^/?#]*(?:googleusercontent|ggpht)\.com\/[^?#]*?)=w\d+-h\d+((?:-[a-z][a-z0-9]*)*)$/i);
  if (google) return `${google[1]}=w1200-h1200${google[2].replace(/-s(?=-|$)/g, "")}`;
  const youtube = url.match(/^(https:\/\/i\.ytimg\.com\/vi(?:_webp)?\/[\w-]+\/)(?:default|mqdefault|hqdefault|sddefault)(\.jpg|\.webp)(\?.*)?$/i);
  if (youtube) return `${youtube[1]}maxresdefault${youtube[2]}`;
  const caa = url.match(/^(https:\/\/coverartarchive\.org\/[^?#]*\/front)-(?:250|500)$/i);
  if (caa) return `${caa[1]}-1200`;
  const deezer = url.match(/^(https:\/\/[\w-]+\.dzcdn\.net\/images\/cover\/(?:[0-9a-f]+\/)?)\d+x\d+(-\d+-\d+-\d+-\d+\.(?:jpg|png))$/i);
  if (deezer) return `${deezer[1]}1000x1000${deezer[2]}`;
  const tidal = url.match(/^(https:\/\/resources\.tidal\.com\/images\/[^?#]+\/)\d+x\d+(\.jpg)$/i);
  if (tidal) return `${tidal[1]}1280x1280${tidal[2]}`;
  const apple = url.match(/^(https:\/\/[^/]*mzstatic\.com\/.+\/)\d+x\d+(?:bb|cc|sr)?(?:-\d+)?(\.(?:jpg|png|webp))$/i);
  if (apple) return `${apple[1]}1200x1200bb${apple[2]}`;
  const bandcamp = url.match(/^(https:\/\/f\d+\.bcbits\.com\/img\/a\d+)_(?:2|3|5|7|9|16|23|42|43|65)(\.jpg)$/i);
  if (bandcamp) return `${bandcamp[1]}_10${bandcamp[2]}`;
  const soundcloud = url.match(/^(https:\/\/i1?\.sndcdn\.com\/[^?#]*?-)(?:large|t\d+x\d+|crop|badge|small|tiny)(\.jpg)$/i);
  if (soundcloud) return `${soundcloud[1]}t500x500${soundcloud[2]}`;
  const lastfm = url.match(/^(https:\/\/[^/]*(?:lastfm\.freetls\.fastly\.net|last\.fm)\/i\/u\/)(?:\d+s|\d+x\d+|avatar\d+s|ar0)\/([0-9a-f]+(?:\.\w+)?)$/i);
  if (lastfm) return `${lastfm[1]}770x0/${lastfm[2]}`;
  return url;
}

/** Candidate URLs for a large display: high resolution first, then the originals (load-error fallbacks). */
export function highResArtworkSources(urls: readonly (string | null | undefined)[]): string[] {
  const result: string[] = [];
  const add = (url: string) => { if (!result.includes(url)) result.push(url); };
  for (const url of urls) {
    if (!url) continue;
    const high = highResArtworkUrl(url);
    add(high);
    if (high !== url) {
      const hq = url.replace(/\/(?:default|mqdefault|sddefault)(\.jpg|\.webp)/i, "/hqdefault$1");
      if (/\/ytimg\.com\/|i\.ytimg\.com/.test(url) && hq !== url) add(hq);
      add(url);
    }
  }
  return result;
}
