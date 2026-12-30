import { copyText } from "./copy-text";
import type { Track } from "./types";
import { validYoutubeDescriptionId } from "./youtube-description";

type Match = { videoId: string; verified: boolean } | null;
type Notify = (message: string, retry?: () => void) => void;
const url = (id: string) => `https://www.youtube.com/watch?v=${id}`;
export const lookingOnYouTube = "Looking for this song on YouTube…";
const failed = "Couldn’t reach YouTube. Try again.";

// WebKit checks user activation at write(), before the lookup has finished.
function reserveClipboard(result: Promise<Match>, current: () => boolean) {
  if (!globalThis.isSecureContext || !navigator.clipboard?.write || typeof ClipboardItem === "undefined") return;
  const text = result.then(match => {
    if (!current() || !match || !validYoutubeDescriptionId(match.videoId)) throw new Error();
    return new Blob([url(match.videoId)], { type: "text/plain" });
  });
  // Some browsers reject write before consuming the promise.
  void text.catch(() => {});
  try {
    return navigator.clipboard.write([new ClipboardItem({ "text/plain": text })]).then(() => true, () => false);
  } catch { return; }
}

export function youtubeLinkCopier(resolve: (track: Track) => Promise<Match>, notify: Notify) {
  const lookups = new Map<string, Promise<Match>>();
  let latest: { key: string; done: Promise<void> } | undefined;
  let generation = 0;
  async function copy(track: Track, key: string, request: number) {
    const current = () => generation === request;
    const show: Notify = (message, retry) => {
      if (!current()) return;
      if (retry) notify(message, retry);
      else notify(message);
    };
    const direct = (track.provider === "youtube" || track.provider === "youtube-music") && validYoutubeDescriptionId(track.providerId);
    let match: Match;
    let reserved;
    if (direct) match = { videoId: track.providerId, verified: true };
    else {
      const timer = setTimeout(() => show(lookingOnYouTube), 250);
      try {
        let result = lookups.get(key);
        if (!result) {
          result = resolve(track).finally(() => lookups.delete(key));
          lookups.set(key, result);
        }
        reserved = reserveClipboard(result, current);
        match = await result;
      } catch { show(failed); return; }
      finally { clearTimeout(timer); }
    }
    if (!current()) return;
    if (!match || !validYoutubeDescriptionId(match.videoId)) {
      show("No matching YouTube video found.");
      return;
    }
    const link = url(match.videoId);
    const success = match.verified ? "YouTube link copied" : "YouTube link copied. Best match, not verified.";
    const retry = async () => {
      if (!current()) return;
      try { await copyText(link); show(success); }
      catch { show("YouTube link found", retry); }
    };
    if (!reserved) await retry();
    else if (await reserved) show(success);
    else show("YouTube link found", retry);
  }
  return (track: Track) => {
    const key = track.id || JSON.stringify([track.artist, track.title, track.album]);
    if (latest?.key === key) return latest.done;
    const request = ++generation;
    const done = copy(track, key, request).finally(() => {
      if (generation === request) latest = undefined;
    });
    latest = { key, done };
    return done;
  };
}
