/** Point where a ray from the centre at `angleDeg` (0 = up, clockwise) meets a rounded rectangle (half sizes hw, hh, corner radius r) or a circle. */
export function ringPoint(angleDeg: number, hw: number, hh: number, r: number, circular: boolean): { x: number; y: number } {
  const a = (angleDeg * Math.PI) / 180, dx = Math.sin(a), dy = -Math.cos(a);
  if (circular) { const rad = Math.min(hw, hh); return { x: dx * rad, y: dy * rad }; }
  const rr = Math.max(0, Math.min(r, hw, hh));
  const t = Math.min(dx ? hw / Math.abs(dx) : Infinity, dy ? hh / Math.abs(dy) : Infinity);
  const px = dx * t, py = dy * t;
  if (rr > 0 && Math.abs(px) > hw - rr && Math.abs(py) > hh - rr) {
    const cx = Math.sign(dx) * (hw - rr), cy = Math.sign(dy) * (hh - rr);
    const b = dx * cx + dy * cy, c = cx * cx + cy * cy - rr * rr;
    const s = b + Math.sqrt(Math.max(0, b * b - c));
    return { x: dx * s, y: dy * s };
  }
  return { x: px, y: py };
}

/** Comet brightness behind the head: d = degrees behind the head (0..TAIL_DEG); matches the old conic gradient (0 at the tail, peak just behind the head, 0 at the head). */
export const COMET_TAIL_DEG = 78;
export function cometAlpha(d: number): number {
  if (d <= 0 || d >= COMET_TAIL_DEG) return 0;
  const g = 360 - d; // gradient position in degrees: 282..360
  if (g < 306) return 0.16 * (g - 282) / 24;
  if (g < 342) return 0.16 + (0.7 - 0.16) * (g - 306) / 36;
  if (g < 357) return 0.7 + 0.3 * (g - 342) / 15;
  return 1 * (360 - g) / 3;
}
