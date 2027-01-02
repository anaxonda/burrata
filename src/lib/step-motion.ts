/**
 * WebKitGTK (the Linux desktop app) redraws the whole window 60 times a second while any CSS or Web Animation runs,
 * also a stepped one. There, a slow endless motion is a paused CSS animation (`html.stepped-motion` rules) whose
 * `animation-delay` subtracts `--motion-at`, and one shared timer moves that on: one redraw per step. Other engines
 * compose such animations cheaply, so they keep the plain CSS animation and no timer exists there.
 */
import { prefersReducedMotion } from "./phone-motion";
import { onReducedMotionChange } from "./reduced-motion.svelte";

export function isWebKitGtk(agent = globalThis.navigator?.userAgent ?? ""): boolean {
  return /Linux/.test(agent) && /AppleWebKit/.test(agent) && !/Chrome|Chromium|Android/.test(agent);
}

const STEP_MS = 170;
export interface StepMotion {
  moving: boolean;
  /** Something else lies over the element (which no observer reports). */
  covered?: (node: HTMLElement) => boolean;
}
interface Mover extends StepMotion { node: HTMLElement; at: number; seen: boolean }

const movers = new Map<Element, Mover>();
let timer: ReturnType<typeof setInterval> | undefined;
let stop: (() => void) | undefined;
let observer: IntersectionObserver | undefined;

// `window-idle`: the window has been without focus for a minute (window-idle.svelte.ts).
const still = () => document.hidden || prefersReducedMotion() || document.documentElement.classList.contains("window-idle");

function step() {
  for (const mover of movers.values()) {
    if (!mover.moving || !mover.seen || mover.covered?.(mover.node)) continue;
    mover.at += STEP_MS / 1000;
    mover.node.style.setProperty("--motion-at", `${mover.at.toFixed(2)}s`);
  }
}

/** The timer exists only while something visible should move. */
function schedule() {
  const needed = !still() && [...movers.values()].some(mover => mover.moving && mover.seen);
  if (needed) timer ??= setInterval(step, STEP_MS);
  else if (timer !== undefined) { clearInterval(timer); timer = undefined; }
}

function listen(): () => void {
  document.documentElement.classList.add("stepped-motion");
  const unwatch = onReducedMotionChange(schedule);
  document.addEventListener("visibilitychange", schedule);
  const classes = new MutationObserver(schedule);
  classes.observe(document.documentElement, { attributeFilter: ["class"] });
  if (typeof IntersectionObserver !== "undefined") observer = new IntersectionObserver(entries => {
    for (const entry of entries) { const mover = movers.get(entry.target); if (mover) mover.seen = entry.isIntersecting; }
    schedule();
  });
  return () => {
    unwatch();
    document.removeEventListener("visibilitychange", schedule);
    classes.disconnect();
    observer?.disconnect();
    observer = undefined;
  };
}

/** Svelte action for an element whose (or whose children's) animation is stepped. */
export function stepMotion(element: HTMLElement | SVGElement, options: StepMotion) {
  const node = element as HTMLElement;
  if (!isWebKitGtk()) return {};
  stop ??= listen();
  const mover: Mover = { ...options, node, at: 0, seen: true };
  movers.set(node, mover);
  observer?.observe(node);
  schedule();
  return {
    update(next: StepMotion) { Object.assign(mover, next); schedule(); },
    destroy() {
      movers.delete(node);
      observer?.unobserve(node);
      schedule();
      if (!movers.size) { stop?.(); stop = undefined; }
    },
  };
}
