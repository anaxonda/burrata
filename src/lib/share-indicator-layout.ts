/** Vertical padding kept between the sharing marker and the bar's top (progress line) or bottom edge. */
export const SHARE_INDICATOR_EDGE_PAD = 8;
/** The marker is never taller than this, whatever the bar or a stray rule does to it. */
export const SHARE_INDICATOR_MAX_HEIGHT = 40;

/**
 * Centre line (px from the bar's top) for the sharing marker: the wanted centre, moved so the marker's whole box
 * stays at least `pad` inside the bar. A bar too short for the marker plus both pads centres it instead.
 */
export function clampShareIndicatorCenter(wanted: number, height: number, barHeight: number, pad = SHARE_INDICATOR_EDGE_PAD): number {
  const h = Math.min(Math.max(height, 0), SHARE_INDICATOR_MAX_HEIGHT);
  const min = pad + h / 2;
  const max = barHeight - pad - h / 2;
  if (max < min) return barHeight / 2;
  return Math.min(Math.max(wanted, min), max);
}
