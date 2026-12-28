/** Where in its recognized recording the playing radio song is. The engine keeps it (radio_song_clock.rs). */
export interface RadioSongClock {
  /** Playback position at which `songSeconds` of the recording was heard. */
  position: number;
  songSeconds: number;
  /** Some stations play a song up to two percent faster. */
  speed: number;
  /** The last correction, fading out over `easeOver` seconds, so that lyrics never hop. */
  easeSeconds: number;
  easeOver: number;
}
export interface RadioLyrics {
  shazamId?: string | null;
  isrc?: string | null;
  artist: string;
  title: string;
  /** Length of the recognized recording; synced lyrics must fit it. Unknown until a catalog named it. */
  durationSeconds: number | null;
  /** Absent while the position is not known: the lyrics stay readable and do not move. */
  clock: RadioSongClock | null;
}

export function radioSongPosition(clock: RadioSongClock, position: number): number {
  const passed = position - clock.position;
  return clock.songSeconds + passed * clock.speed + clock.easeSeconds * Math.min(1, Math.max(0, 1 - passed / clock.easeOver));
}

/** The recording's identity: lyrics are loaded again when it, or its length, becomes known. */
export function radioRecordingKey(radio: RadioLyrics | null | undefined): string {
  return radio && (radio.durationSeconds || radio.shazamId || radio.isrc) ? JSON.stringify([radio.artist, radio.title, radio.shazamId, radio.isrc, radio.durationSeconds]) : "";
}
