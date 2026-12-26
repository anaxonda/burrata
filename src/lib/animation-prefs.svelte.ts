/**
 * Device-local "Animations" switch (Settings -> Appearance), on by default. Off marks the root element: animations-off.css
 * then stops every CSS transition and animation of the interface, and prefersReducedMotion() (phone-motion.ts) answers
 * true for movement started by script. Visualisations have their own options and read reducedMotionPref instead.
 */
import { ANIMATIONS_OFF_CLASS } from "./phone-motion";

export const ANIMATIONS_KEY = "burrata.animations.v1";

function load(): boolean {
  try { return globalThis.localStorage?.getItem(ANIMATIONS_KEY) !== "0"; } catch { return true; }
}

class AnimationPrefs {
  #on = $state(true);
  constructor() { this.reload(); }
  get on() { return this.#on; }
  set(on: boolean) {
    this.#show(on);
    try { globalThis.localStorage?.setItem(ANIMATIONS_KEY, on ? "1" : "0"); } catch { /* Session only. */ }
  }
  reload() { this.#show(load()); }
  #show(on: boolean) {
    this.#on = on;
    if (typeof document !== "undefined") document.documentElement.classList.toggle(ANIMATIONS_OFF_CLASS, !on);
  }
}
export const animationPrefs = new AnimationPrefs();
