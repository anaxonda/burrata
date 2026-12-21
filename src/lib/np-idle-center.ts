/**
 * Phone portrait Now Playing with the controls hidden: the cover and the slim title / seek block are centred, as one
 * group, between the safe areas. The cover moves with one transform; the block is placed at its final spot.
 */
export const IDLE_GROUP_GAP = 8;

export interface IdleLayout { /** Translation of the artwork stage. */ shift: number; /** Viewport top of the title block. */ slimTop: number }

export function idleGroupLayout(input: {
  /** Untransformed viewport position and height of the cover. */ coverTop: number; coverHeight: number;
  /** Height of the title / seek block, 0 when there is none. */ slimHeight: number;
  viewportHeight: number; safeTop: number; safeBottom: number;
}): IdleLayout {
  const group = input.coverHeight + (input.slimHeight > 0 ? IDLE_GROUP_GAP + input.slimHeight : 0);
  const top = input.safeTop + Math.max(0, (input.viewportHeight - input.safeTop - input.safeBottom - group) / 2);
  return { shift: Math.round(top - input.coverTop), slimTop: Math.round(top + input.coverHeight + IDLE_GROUP_GAP) };
}

/** Measure from layout offsets, which ignore transforms, so a measurement taken mid-motion is still correct. */
export function measureIdleGroup(shell: ParentNode, viewportHeight: number): IdleLayout | null {
  const view = shell.querySelector<HTMLElement>(".now-playing-view");
  const stage = view?.querySelector<HTMLElement>(".artwork-stage");
  const cover = stage?.querySelector<HTMLElement>(".hero-art");
  if (!view || !stage || !cover || !cover.offsetHeight) return null;
  const slim = shell.querySelector<HTMLElement>(".np-slim-keep");
  const style = getComputedStyle(view);
  return idleGroupLayout({
    coverTop: view.offsetTop + stage.offsetTop + cover.offsetTop, coverHeight: cover.offsetHeight,
    slimHeight: slim?.offsetHeight ?? 0, viewportHeight,
    safeTop: parseFloat(style.paddingTop) || 0, safeBottom: parseFloat(style.scrollPaddingBottom) || 0,
  });
}
