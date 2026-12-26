/** A pasted YouTube or YouTube Music playlist address, as the URL that opens it; null for anything else. */
export function parseYoutubePlaylistLink(value: string): string | null {
  try {
    const url = new URL(value.trim());
    if (url.protocol !== "https:" || url.username || url.password || url.port
      || !["www.youtube.com", "youtube.com", "music.youtube.com"].includes(url.hostname)
      || url.pathname !== "/playlist") return null;
    const id = url.searchParams.get("list");
    return id && /^[A-Za-z0-9_-]{10,80}$/.test(id) ? `https://www.youtube.com/playlist?list=${id}` : null;
  } catch {
    return null;
  }
}
