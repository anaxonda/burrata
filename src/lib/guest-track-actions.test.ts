import { expect, it } from "vitest";
import { limitToGuest } from "./guest-track-actions";
import { allowedFrom } from "./my-permissions";

const all = Object.fromEntries(["play", "radio", "next", "queue", "like", "playlist", "searchYouTube", "note", "download", "deviceDownload", "details", "artist", "share", "source"].map(id => [id, () => {}]));
const guest = (permissions: object) => allowedFrom({ kind: "guest", permissions: { library: { mode: "all" }, searchOnline: false, playback: "none", browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: false, downloadOnServer: false, ...permissions } as never });

it("hides host-only and disallowed actions from a guest", () => {
  // The library is shared, so the guest may play and queue on their own device; nothing else is offered.
  expect(Object.keys(limitToGuest(all, guest({})))).toEqual(["play", "next", "queue", "like", "details", "artist"]);
  // With no library shared there is no artist page to go to.
  expect(Object.keys(limitToGuest(all, guest({ library: { mode: "none" } })))).toEqual(["details"]);
});
it("offers Add to playlist for an editable host playlist without browser playlists", () => {
  const ids = (permissions: object) => Object.keys(limitToGuest(all, guest(permissions)));
  expect(ids({ editPlaylists: { mode: "all" } })).toContain("playlist");
  // Permission to save lets a guest deposit their own playlist, not add tracks to one: that needs a browser playlist first.
  expect(ids({ savePlaylistsOnServer: true })).not.toContain("playlist");
  expect(ids({})).not.toContain("playlist");
});
it("offers play and queue without the host playback switch", () => {
  expect(Object.keys(limitToGuest(all, guest({ playback: "none" })))).toEqual(expect.arrayContaining(["play", "queue", "next"]));
  expect(Object.keys(limitToGuest(all, guest({ playback: "none" })))).not.toContain("radio");
});
it("keeps what the permissions allow", () => {
  const ids = Object.keys(limitToGuest(all, guest({ playback: "full", browserPlaylists: true, saveToDevice: true, youtube: "playlists" })));
  expect(ids).toEqual(expect.arrayContaining(["play", "next", "queue", "playlist", "deviceDownload", "searchYouTube"]));
  for (const hidden of ["note", "download", "share", "source"]) expect(ids).not.toContain(hidden);
});
it("offers the online artist, album and song radio with online search alone", () => {
  const handlers = { ...all, album: () => {} };
  const ids = (permissions: object) => Object.keys(limitToGuest(handlers, guest({ library: { mode: "none" }, ...permissions })));
  expect(ids({ searchOnline: true })).toEqual(expect.arrayContaining(["artist", "album", "radio"]));
  for (const hidden of ["artist", "album", "radio"]) expect(ids({})).not.toContain(hidden);
});

it("allows copying exactly when a guest can play", () => {
  const handlers = { play: () => {}, copyYouTube: () => {} };
  for (const permissions of [{}, { library: { mode: "none" } }, { library: { mode: "none" }, searchOnline: true }]) {
    const actions = limitToGuest(handlers, guest(permissions));
    expect(Boolean(actions.copyYouTube)).toBe(Boolean(actions.play));
  }
  expect(limitToGuest(handlers, allowedFrom({ kind: "party" } as never)).copyYouTube).toBeUndefined();
});
