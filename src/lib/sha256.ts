// SHA-256 as hex, at once and also on plain-HTTP pages, where `crypto.subtle` is missing.
const K = Array.from({ length: 64 }, () => 0);
const H = Array.from({ length: 8 }, () => 0);
for (let candidate = 2, found = 0; found < 64; candidate++) {
  let prime = true;
  for (let divisor = 2; divisor * divisor <= candidate; divisor++) if (candidate % divisor === 0) { prime = false; break; }
  if (!prime) continue;
  if (found < 8) H[found] = (Math.sqrt(candidate) % 1 * 2 ** 32) | 0;
  K[found++] = (Math.cbrt(candidate) % 1 * 2 ** 32) | 0;
}
const rotate = (value: number, by: number) => value >>> by | value << (32 - by);

export function sha256Hex(text: string): string {
  const bytes = new TextEncoder().encode(text);
  const words = new Uint32Array((bytes.length + 72 >> 6) * 16);
  bytes.forEach((byte, at) => { words[at >> 2]! |= byte << (24 - (at % 4) * 8); });
  words[bytes.length >> 2]! |= 0x80 << (24 - (bytes.length % 4) * 8);
  words[words.length - 1] = bytes.length * 8;
  const state = H.slice();
  const w = new Int32Array(64);
  for (let block = 0; block < words.length; block += 16) {
    let [a, b, c, d, e, f, g, h] = state as [number, number, number, number, number, number, number, number];
    for (let i = 0; i < 64; i++) {
      if (i < 16) w[i] = words[block + i]!;
      else {
        const x = w[i - 15]!, y = w[i - 2]!;
        w[i] = w[i - 16]! + (rotate(x, 7) ^ rotate(x, 18) ^ x >>> 3) + w[i - 7]! + (rotate(y, 17) ^ rotate(y, 19) ^ y >>> 10) | 0;
      }
      const first = h + (rotate(e, 6) ^ rotate(e, 11) ^ rotate(e, 25)) + (e & f ^ ~e & g) + K[i]! + w[i]! | 0;
      const second = (rotate(a, 2) ^ rotate(a, 13) ^ rotate(a, 22)) + (a & b ^ a & c ^ b & c) | 0;
      h = g; g = f; f = e; e = d + first | 0; d = c; c = b; b = a; a = first + second | 0;
    }
    [a, b, c, d, e, f, g, h].forEach((value, i) => { state[i] = state[i]! + value | 0; });
  }
  return state.map(value => (value >>> 0).toString(16).padStart(8, "0")).join("");
}
