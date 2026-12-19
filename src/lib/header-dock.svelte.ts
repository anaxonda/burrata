import type { Snippet } from "svelte";

/**
 * Wide layouts put a list page's search field in the app header row, next to Back / Forward / New tab and the page
 * actions (one top row, as on the phone). The app header renders `headerDock.content` in its search slot; a ListHeader
 * with `dock` offers its bar here and renders nothing itself while it owns the slot. Without a slot (phone, dialogs,
 * sidebars) the ListHeader renders in place as before.
 */
export const headerDock = $state<{ host: boolean; owner: symbol | null; content: Snippet | null }>({ host: false, owner: null, content: null });

/** Offer `content` to the header slot. Returns a release function, or null when there is no slot. */
export function claimHeaderDock(owner: symbol, content: Snippet): (() => void) | null {
  if (!headerDock.host) return null;
  headerDock.owner = owner;
  headerDock.content = content;
  return () => {
    if (headerDock.owner !== owner) return;
    headerDock.owner = null;
    headerDock.content = null;
  };
}
