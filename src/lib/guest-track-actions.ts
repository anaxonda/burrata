import type { Allowed } from "./my-permissions";
import type { ActionHandlers } from "./track-actions";

/**
 * Drops the track-menu actions a browser guest's permissions (`get_my_permissions`) do not allow. The server
 * still refuses them; this keeps the menu from offering host-only actions. One check for every track menu.
 */
export function limitToGuest(handlers: ActionHandlers, allowed: Allowed): ActionHandlers {
  // A guest listens and queues on their own device; the host playback switch only governs the host's speakers.
  const listens = allowed.library !== "none" || allowed.search;
  const gates: Record<string, boolean> = {
    play: listens,
    copyYouTube: listens,
    // Plays on the guest's own device; the recommendations come from the online search.
    radio: allowed.search,
    // From the shared library, or from the online catalog.
    artist: allowed.sharedLibrary || allowed.search,
    album: allowed.sharedLibrary || allowed.search,
    // Looks things up in host search tools.
    moreInfo: allowed.search,
    next: listens,
    queue: listens,
    // Any destination the guest may write to: their browser, or a host playlist they may edit.
    playlist: allowed.browserPlaylists || allowed.editPlaylists !== "none",
    searchYouTube: allowed.youtube !== "off",
    download: allowed.downloadOnServer,
    deviceDownload: allowed.saveToDevice,
    // The guest's own like, kept in this browser.
    like: listens,
    // Host-only: notes, files and external opener.
    note: false,
    bookmarks: false,
    share: false,
    source: false,
    mpv: false,
    locate: false,
    chapters: false,
  };
  return Object.fromEntries(Object.entries(handlers).filter(([id]) => gates[id] ?? true));
}
