// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it } from "vitest";
import TrackFiles from "./TrackFiles.svelte";
import type { LocalAsset } from "./lib/types";

describe("TrackFiles", () => {
  let component: unknown = null;
  afterEach(() => { if (component) void unmount(component); component = null; document.body.innerHTML = ""; });

  it("renders a file whose host path was withheld from a remote client", () => {
    // Regression: Track info for a local track threw on path.split and left the Lyrics panel on screen.
    const asset = { id: "a1", finalCodec: "flac", processing: "complete" } as unknown as LocalAsset;
    const target = document.body.appendChild(document.createElement("div"));
    component = mount(TrackFiles, { target, props: { assets: [asset] } });
    expect(target.textContent).toContain("Audio file");
    expect(target.textContent).toContain("FLAC");
  });
});
