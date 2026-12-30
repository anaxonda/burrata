import { copyText } from "./copy-text";
import type { Track } from "./types";
import { validYoutubeDescriptionId } from "./youtube-description";

type Match = { videoId: string; verified: boolean } | null;
type Notify = (message: string, retry?: () => void) => void;
const url = (id: string) => `https://www.youtube.com/watch?v=${id}`;
export const lookingOnYouTube = "Looking for this song on YouTube…";
const failed = "Couldn’t reach YouTube. Try again.";

// WebKit checks user activation at write(), before the lookup has finished.
function reserveClipboard(result: Promise<Match>) {
  if (!globalThis.isSecureContext || !navigator.clipboard?.write || typeof ClipboardItem === "undefined") return;
  const text = result.then(match => {
    if (!match || !validYoutubeDescriptionId(match.videoId)) throw new Error();
    return new Blob([url(match.videoId)], { type: "text/plain" });
  });
  // Some browsers reject write before consuming the promise.
  void text.catch(() => {});
  try {
    return navigator.clipboard.write([new ClipboardItem({ "text/plain": text })]).then(() => true, () => false);
  } catch { return; }
}

export function youtubeLinkCopier(resolve: (track: Track) => Promise<Match>, notify: Notify) {
  const pending = new Map<string, Promise<void>>();
  async function copy(track: Track) {
    const direct = (track.provider === "youtube" || track.provider === "youtube-music") && validYoutubeDescriptionId(track.providerId);
    let match: Match;
    let reserved;
    if (direct) match = { videoId: track.providerId, verified: true };
    else {
      const timer = setTimeout(() => notify(lookingOnYouTube), 250);
      try {
        const result = resolve(track);
        reserved = reserveClipboard(result);
        match = await result;
      } catch { notify(failed); return; }
      finally { clearTimeout(timer); }
    }
    if (!match || !validYoutubeDescriptionId(match.videoId)) {
      notify("No matching YouTube video found.");
      return;
    }
    const link = url(match.videoId);
    const success = match.verified ? "YouTube link copied" : "YouTube link copied. Best match, not verified.";
    const retry = async () => {
      try { await copyText(link); notify(success); }
      catch { notify("YouTube link found", retry); }
    };
    if (!reserved) await retry();
    else if (await reserved) notify(success);
    else notify("YouTube link found", retry);
  }
  return (track: Track) => {
    const key = track.id || JSON.stringify([track.artist, track.title, track.album]);
    const existing = pending.get(key);
    if (existing) return existing;
    const request = copy(track).finally(() => pending.delete(key));
    pending.set(key, request);
    return request;
  };
}
