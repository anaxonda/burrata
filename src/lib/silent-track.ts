const RATE = 8000;
/** Safari halts for about a second at every repeat: long, so that this rarely meets a change of song. */
const SECONDS = 300;

/** iPhone and iPad, whose Safari also calls itself a Mac. */
export function isIos(browser: Pick<Navigator, "userAgent" | "maxTouchPoints"> | undefined = typeof navigator === "undefined" ? undefined : navigator): boolean {
  return !!browser && (/iPhone|iPad|iPod/.test(browser.userAgent) || (/Macintosh/.test(browser.userAgent) && browser.maxTouchPoints > 1));
}

/** Five minutes of silence as a WAV file (2.4 MB): every browser plays it, and nothing has to be fetched. */
export function silentWav(): Blob {
  const samples = RATE * SECONDS;
  const header = new DataView(new ArrayBuffer(44));
  const text = (at: number, value: string) => { for (let i = 0; i < value.length; i++) header.setUint8(at + i, value.charCodeAt(i)); };
  text(0, "RIFF"); header.setUint32(4, 36 + samples, true); text(8, "WAVEfmt ");
  header.setUint32(16, 16, true); header.setUint16(20, 1, true); header.setUint16(22, 1, true);
  header.setUint32(24, RATE, true); header.setUint32(28, RATE, true);
  header.setUint16(32, 1, true); header.setUint16(34, 8, true);
  text(36, "data"); header.setUint32(40, samples, true);
  return new Blob([header.buffer, new Uint8Array(samples).fill(128)], { type: "audio/wav" });
}

/**
 * Plays under the songs on iOS. With the screen off, the change from one song's element to the next one's can
 * leave the new song frozen after a quarter of a second; it does not while another element keeps the sound going
 * (measured on iOS 27.2.1: frozen at the third song without it, no change of song with it).
 */
export function createSilentTrack(): HTMLAudioElement {
  const audio = new Audio();
  audio.loop = true;
  audio.preload = "auto";
  audio.src = URL.createObjectURL(silentWav());
  return audio;
}
