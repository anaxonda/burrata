import type { Allowed } from "./my-permissions";
import type { ActionHandlers } from "./track-actions";

/**
 * Drops the track-menu actions a browser guest's permissions (`get_my_permissions`) do not allow. The server
 * still refuses them; this keeps the menu from offering host-only actions. One check for every track menu.
 */
export function limitToGuest(handlers: ActionHandlers, allowed: Allowed): ActionHandlers {
  const gates: Record<string, boolean> = {
    play: allowed.fullControl,
    radio: allowed.fullControl,
    next: allowed.queue,
    queue: allowed.queue,
    playlist: allowed.browserPlaylists,
    searchYouTube: allowed.youtube !== "off",
    download: allowed.downloadOnServer,
    deviceDownload: allowed.saveToDevice,
    // Host-only: the host's liked songs, notes, files and external opener.
    like: false,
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
