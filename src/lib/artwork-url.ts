/** Accept only small, credential-free HTTPS artwork URLs from normalized provider DTOs. */
export function safeArtworkUrl(value: unknown): string | null {
  if (typeof value !== "string" || value.length === 0 || value.length > 2048) return null;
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
