import { getContext } from "svelte";
/**
 * Phone pages that show a hero (artist, album, playlist) have exactly one ⋯ in the hero action row. The page-level
 * options that used to hide behind a second ⋯ in the toolbar are offered as "Page options…" inside that menu; this
 * event asks the app shell to open them.
 */
export const PAGE_OPTIONS_EVENT = "burrata:page-options";
export function requestPageOptions(): void {
  if (typeof window !== "undefined") window.dispatchEvent(new Event(PAGE_OPTIONS_EVENT));
}

export function pageOptionsAvailable() {
  return getContext<(() => boolean) | undefined>(PAGE_OPTIONS_EVENT) ?? (() => true);
}
