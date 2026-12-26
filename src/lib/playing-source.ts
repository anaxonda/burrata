import type { Candidate, Track } from "./types";

type StreamQuality = { codec?: string; bitrateKbps?: number; bitDepth?: number; sampleRate?: number } | null | undefined;

const LABELS: Record<string, string> = {
  youtube: "YouTube", soundcloud: "SoundCloud", bandcamp: "Bandcamp", monochrome: "Monochrome",
  spotify: "Spotify", deezer: "Deezer", soulseek: "Soulseek", slskd: "Soulseek",
};
const LOSSLESS = /^(flac|alac|wav|aiff|ape|wv|tta|pcm)$/i;

/** Compact "Playing from SoundCloud · 96 kbps" text when the audio actually
 *  comes from a different provider than the row the user picked (for example a
 *  Monochrome row that fell back because verification is missing). `null` when
 *  the source matches the row or is not known. */
export function playingSourceNote(track: Pick<Track, "provider"> | null | undefined, candidate: Pick<Candidate, "provider" | "formats"> | null | undefined, quality?: StreamQuality): string | null {
  const provider = candidate?.provider?.trim().toLowerCase();
  const rowProvider = track?.provider?.trim().toLowerCase();
  if (!provider || !rowProvider || provider === rowProvider || !LABELS[rowProvider]) return null;
  const label = LABELS[provider] ?? provider;
  const format = candidate?.formats?.[0];
  const codec = quality?.codec?.trim() || format?.extension || "";
  // What is playing decides; the row's claim counts only until that is known.
  const lossless = quality?.codec?.trim() ? LOSSLESS.test(codec) : Boolean(format?.lossless) || LOSSLESS.test(codec);
  const kbps = quality?.bitrateKbps ?? (format as { bitrateKbps?: number } | undefined)?.bitrateKbps;
  const detail = lossless
    ? "lossless"
    : kbps && kbps > 0 ? `${Math.round(kbps)} kbps` : codec ? codec.toUpperCase() : "";
  return detail ? `Playing from ${label} · ${detail}` : `Playing from ${label}`;
}
