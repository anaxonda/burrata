import { expect, test } from "vitest";
import { pausedMirrorLabel } from "./paused-mirror-label";

test("names every kind of paused playlist file", () => {
  const collections = [{ id: "c1", name: "Road set" }];
  expect(["c1", "favorites", "history", "section:c1:s1", "section:favorites:s1", "gone"].map((key) => pausedMirrorLabel(key, collections)))
    .toEqual(["Road set", "Liked Songs", "Listening History", "Road set (section)", "Liked Songs (section)", "playlist"]);
});
