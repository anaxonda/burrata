import { MediaQuery } from "svelte/reactivity";

import { PHONE_MAX_WIDTH, PHONE_SHORT_MAX_HEIGHT } from "./breakpoints";
// The single breakpoint at which the shared UI switches to the phone layout. CSS uses the same values through the
// tokens in lib/breakpoints.ts.
export { PHONE_MAX_WIDTH, PHONE_SHORT_MAX_HEIGHT };
export const PHONE_QUERY = `(max-width: ${PHONE_MAX_WIDTH}px), (pointer: coarse) and (max-height: ${PHONE_SHORT_MAX_HEIGHT}px)`;

let query: MediaQuery | undefined;

/** True below the phone breakpoint, or on a touch device with a short screen (landscape phone). Reactive inside effects, deriveds and templates. */
export function isPhone(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  query ??= new MediaQuery(PHONE_QUERY);
  return query.current;
}

/** A small phone (iPhone SE and the like): narrow, or a short screen. The screen's own height counts, not the window's,
    so that the layout does not change when Safari puts its toolbar away; a desktop window has only its own height. */
export const SMALL_PHONE_QUERY = "(max-width: 340px), (max-width: 500px) and (max-device-height: 700px), (max-width: 500px) and (max-height: 600px) and (pointer: fine)";
let smallQuery: MediaQuery | undefined;
/** Reactive: true on a small phone. */
export function isSmallPhone(): boolean {
  if (!isPhone()) return false;
  smallQuery ??= new MediaQuery(SMALL_PHONE_QUERY);
  return smallQuery.current;
}

/** Any phone held upright in a short window (split screen). */
export const SHORT_PHONE_QUERY = `(orientation: portrait) and (max-height: ${PHONE_SHORT_MAX_HEIGHT}px)`;
let shortQuery: MediaQuery | undefined;
/** Reactive: true when Now Playing needs the small-phone layout whatever the phone. */
export function isShortPhone(): boolean {
  if (!isPhone()) return false;
  shortQuery ??= new MediaQuery(SHORT_PHONE_QUERY);
  return shortQuery.current;
}

/** Phone landscape: a short, wide screen (CSS: PHONE_SHORT_MAX_HEIGHT in orientation: landscape blocks). */
export const PHONE_LANDSCAPE_MAX_HEIGHT = PHONE_SHORT_MAX_HEIGHT;
export const PHONE_LANDSCAPE_QUERY = `(orientation: landscape) and (max-height: ${PHONE_LANDSCAPE_MAX_HEIGHT}px)`;
export type PhoneLayoutMode = "portrait" | "landscape";

/** Layout mode for a viewport: landscape when wider than tall and no taller than 500px. */
export function phoneLayoutMode(width: number, height: number): PhoneLayoutMode {
  return width > height && height <= PHONE_LANDSCAPE_MAX_HEIGHT ? "landscape" : "portrait";
}

let landscapeQuery: MediaQuery | undefined;
/** Reactive: true on a phone held in landscape. */
export function isPhoneLandscape(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  landscapeQuery ??= new MediaQuery(PHONE_LANDSCAPE_QUERY);
  return landscapeQuery.current;
}
