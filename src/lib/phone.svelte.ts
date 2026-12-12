import { MediaQuery } from "svelte/reactivity";

/** The single breakpoint at which the shared UI switches to the phone layout. Keep in sync with phone-layout.css. */
export const PHONE_MAX_WIDTH = 699;
export const PHONE_QUERY = `(max-width: ${PHONE_MAX_WIDTH}px)`;

let query: MediaQuery | undefined;

/** True below the phone breakpoint. Reactive inside effects, deriveds and templates. */
export function isPhone(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  query ??= new MediaQuery(PHONE_QUERY);
  return query.current;
}
