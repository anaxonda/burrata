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
