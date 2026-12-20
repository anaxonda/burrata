import { expect, it } from "vitest";
import { limitToGuest } from "./guest-track-actions";
import { allowedFrom } from "./my-permissions";

const all = Object.fromEntries(["play", "radio", "next", "queue", "like", "playlist", "searchYouTube", "note", "download", "deviceDownload", "details", "artist", "share", "source"].map(id => [id, () => {}]));
const guest = (permissions: object) => allowedFrom({ kind: "guest", permissions: { library: { mode: "all" }, searchOnline: false, playback: "none", browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: false, downloadOnServer: false, ...permissions } as never });

it("hides host-only and disallowed actions from a guest", () => {
  expect(Object.keys(limitToGuest(all, guest({})))).toEqual(["details", "artist"]);
});
it("keeps what the permissions allow", () => {
  const ids = Object.keys(limitToGuest(all, guest({ playback: "full", browserPlaylists: true, saveToDevice: true, youtube: "playlists" })));
  expect(ids).toEqual(expect.arrayContaining(["play", "next", "queue", "playlist", "deviceDownload", "searchYouTube"]));
  for (const hidden of ["like", "note", "download", "share", "source"]) expect(ids).not.toContain(hidden);
});
