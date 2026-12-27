/** Music, also with the screen off. "auto" lets iOS guess from everything on the page; the microphone needs it. */
export function audioSessionType(type: "playback" | "auto"): void {
  const session = typeof navigator === "undefined" ? undefined : (navigator as { audioSession?: { type: string } }).audioSession;
  try { if (session && session.type !== type) session.type = type; } catch { /* not supported */ }
}
