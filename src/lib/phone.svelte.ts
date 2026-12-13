import { MediaQuery } from "svelte/reactivity";

/** The single breakpoint at which the shared UI switches to the phone layout. Keep in sync with phone-layout.css. */
export const PHONE_MAX_WIDTH = 699;
/** Phones in landscape are wider than the breakpoint but short: touch devices up to 500px tall keep the phone layout. */
export const PHONE_SHORT_MAX_HEIGHT = 500;
export const PHONE_QUERY = `(max-width: ${PHONE_MAX_WIDTH}px), (pointer: coarse) and (max-height: ${PHONE_SHORT_MAX_HEIGHT}px)`;

let query: MediaQuery | undefined;

/** True below the phone breakpoint, or on a touch device with a short screen (landscape phone). Reactive inside effects, deriveds and templates. */
export function isPhone(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  query ??= new MediaQuery(PHONE_QUERY);
  return query.current;
}

/** Phone landscape: a short, wide screen. Keep in sync with the landscape media blocks in phone-layout.css. */
export const PHONE_LANDSCAPE_MAX_HEIGHT = 500;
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
