/**
 * Raw tool output (ffmpeg, yt-dlp, the HTTP client) never reaches the screen: it becomes one short sentence.
 * The full text stays in playback diagnostics on the engine side.
 */
import { classifyPlaybackFailure, type FailureCategory } from "./playback-failure";

const RAW = [
  /\b(?:ffmpeg|ffprobe|yt-dlp) exited with (?:status|code)\b/i,
  /\b(?:ffmpeg|ffprobe) (?:failed|error)\s*:/i,
  /\[(?:https?|tls|tcp|hls|mov|matroska|opus|aac|mp3|flac|ogg|in|out|AVIOContext)[^\]\n]*@ (?:0x)?[0-9a-f]+\]/i,
  /\bServer returned (?:\d|4XX|5XX)/i,
  /\bHTTP error \d{3} [A-Z]/,
  /\bError opening input\b/i,
  /\bInvalid data found when processing input\b/i,
  /(?:^|\n|: )ERROR: \[[\w:+.-]+\]/,
  /\bTraceback \(most recent call last\)/,
  /\berror sending request for url\b/i,
];

export function isRawToolError(text: string): boolean {
  return RAW.some(pattern => pattern.test(text));
}

const PLAIN: Partial<Record<FailureCategory, string>> = {
  timeout: "The source did not answer in time.",
  network: "The network connection to the source failed.",
  rate_limited: "The source is limiting requests. Try again shortly.",
  source_access: "The source refused the audio stream.",
  source_unavailable: "The source is no longer available.",
  source_private: "The source is private.",
  source_deleted: "The source was removed.",
  storage: "The audio could not be read or written on this device.",
  output: "The audio output failed.",
};

/** The short message for raw tool output; other text is returned unchanged. */
export function plainToolError(text: string): string {
  if (!isRawToolError(text)) return text;
  // Words inside an address must not decide the category.
  const words = text.replace(/\b(?:https?|ftp):\/\/[^\s<>"']+/gi, " ");
  return PLAIN[classifyPlaybackFailure(words).category] ?? "The audio could not be played.";
}

/** What may be shown under "Details": the tool and the HTTP status, nothing from the raw text itself. */
export function toolErrorSummary(text: string): string {
  if (!isRawToolError(text)) return "";
  const tool = /\b(ffmpeg|ffprobe|yt-dlp)\b/i.exec(text)?.[1]?.toLowerCase();
  const status = /\b(?:HTTP error |Server returned |status code |HTTP status )([45]\d\d)\b/i.exec(text)?.[1]
    ?? /\b([45]\d\d) (?:Forbidden|Not Found|Gone|Unauthorized|Too Many Requests|Internal Server Error|Bad Gateway|Service Unavailable)\b/i.exec(text)?.[1];
  return [tool, status ? `HTTP ${status}` : ""].filter(Boolean).join(" · ");
}
