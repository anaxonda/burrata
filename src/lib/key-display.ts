/** Musical key notations. Storage is always pitch class + mode (e.g. "Bbm"); this is display only. */
export type KeyNotation = "camelot" | "openkey" | "classic";

const NOTES: Record<string, number> = {
  C: 0, "B#": 0, "C#": 1, Db: 1, D: 2, "D#": 3, Eb: 3, E: 4, Fb: 4, F: 5, "E#": 5,
  "F#": 6, Gb: 6, G: 7, "G#": 8, Ab: 8, A: 9, "A#": 10, Bb: 10, B: 11, Cb: 11,
};
const CLASSIC_NAMES = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

export function parseKey(name: string | null | undefined): { tonic: number; minor: boolean } | null {
  const trimmed = (name ?? "").trim();
  if (!trimmed) return null;
  const minor = /m$/.test(trimmed) && trimmed.length > 1;
  const tonic = NOTES[minor ? trimmed.slice(0, -1) : trimmed];
  return tonic === undefined ? null : { tonic, minor };
}

/** Camelot: C major = 8B, A minor = 8A, one step clockwise per fifth. */
export function camelotCode(tonic: number, minor: boolean): string {
  const major = minor ? (tonic + 3) % 12 : tonic;
  const number = ((major * 7) % 12 + 7) % 12 + 1;
  return `${number}${minor ? "A" : "B"}`;
}

/** Open Key: C major = 1d, A minor = 1m (Camelot number rotated by 5, d/m instead of B/A). */
export function openKeyCode(tonic: number, minor: boolean): string {
  const camelot = camelotCode(tonic, minor);
  const number = (Number.parseInt(camelot, 10) + 4) % 12 + 1;
  return `${number}${minor ? "m" : "d"}`;
}

export function formatKey(name: string | null | undefined, notation: KeyNotation = "camelot"): string {
  const key = parseKey(name);
  if (!key) return (name ?? "").trim();
  if (notation === "camelot") return camelotCode(key.tonic, key.minor);
  if (notation === "openkey") return openKeyCode(key.tonic, key.minor);
  return `${CLASSIC_NAMES[key.tonic]}${key.minor ? "m" : ""}`;
}
