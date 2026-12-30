import type { CurrentTrackLyrics } from "../LyricsPanel.svelte";

export function lyricsTooLong(text: string): boolean {
  return new TextEncoder().encode(text).length > 200 * 1024;
}

// The editor preview and browser-only guest playback share the same LRC reader.
export function pastedLyrics(text: string): CurrentTrackLyrics | null {
  const encoder = new TextEncoder();
  if (!text.trim() || lyricsTooLong(text) ||
      Array.from(text).some(c => /\p{Cc}/u.test(c) && !"\t\r\n".includes(c))) return null;
  const lines: NonNullable<CurrentTrackLyrics["lines"]> = [];
  let sourceOffsetSeconds = 0;
  for (const raw of text.split("\n", 800)) {
    let rest = raw.trim();
    const offset = /^\[offset:\s*([+-]?\d+)\s*\]$/i.exec(rest);
    if (offset && Math.abs(Number(offset[1])) <= 300000) sourceOffsetSeconds = Number(offset[1]) / 1000;
    const times: number[] = [];
    while (times.length < 10) {
      const stamp = /^\[(?:(\d+):)?(\d+):(\d+(?:\.\d+)?)\]/.exec(rest);
      if (!stamp || Number(stamp[2]) >= 60 || Number(stamp[3]) >= 60) break;
      const seconds = Number(stamp[1] ?? 0) * 3600 + Number(stamp[2]) * 60 + Number(stamp[3]);
      if (!Number.isFinite(seconds)) break;
      times.push(seconds);
      rest = rest.slice(stamp[0].length);
    }
    rest = rest.trim();
    if (!times.length || !rest || rest.includes("\t") || encoder.encode(rest).length > 1200) continue;
    for (const timeSeconds of times) lines.push({ timeSeconds, text: rest });
    if (lines.length >= 800) break;
  }
  const choice = { provider: "pasted", pastedText: text, scopeId: "guest" } as const;
  return lines.length
    ? { ...choice, status: "synced", sourceOffsetSeconds, lines: lines.slice(0, 800).sort((a,b) => a.timeSeconds! - b.timeSeconds!) }
    : { ...choice, status: "unsynced", plainLyrics: text };
}
