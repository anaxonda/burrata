import { expect, it } from "vitest";
import { limitToGuest } from "./guest-track-actions";
import { allowedFrom, type MyPermissions } from "./my-permissions";

it("lets a guest who was only given a media server play and queue on their own device", () => {
  const me = { kind: "guest", permissions: { library: { mode: "none" }, libraryAccess: { jellyfin: true }, searchOnline: false, playback: "none",
    editPlaylists: { mode: "none" } } } as unknown as MyPermissions;
  const run = () => {};
  expect(Object.keys(limitToGuest({ play: run, next: run, queue: run, like: run }, allowedFrom(me)))).toEqual(["play", "next", "queue", "like"]);
  me.permissions!.libraryAccess = {};
  expect(Object.keys(limitToGuest({ play: run, next: run, queue: run }, allowedFrom(me)))).toEqual([]);
});
