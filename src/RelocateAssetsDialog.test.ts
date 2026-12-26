// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import RelocateAssetsDialog from "./RelocateAssetsDialog.svelte";

describe("RelocateAssetsDialog", () => {
  it("renders relinkable, ambiguous (skipped), and not-found items and triggers apply/close", async () => {
    const onChooseFolder = vi.fn();
    const onApply = vi.fn();
    const onClose = vi.fn();
    const target = document.createElement("div");
    document.body.append(target);

    const component = mount(RelocateAssetsDialog, {
      target,
      props: {
        preview: {
          oldRoot: "/Old/Music",
          newRoot: "/New/Music",
          missingAssetCount: 3,
          relinkable: [
            {
              assetId: "asset-1",
              recordingId: "rec-1",
              artist: "Artist One",
              title: "Exact Match",
              oldPath: "/Old/Music/a.flac",
              newPath: "/New/Music/a.flac",
              sizeBytes: 1234,
              matchedBy: "relativePath",
            },
          ],
          ambiguous: [
            {
              assetId: "asset-2",
              recordingId: "rec-2",
              artist: "Artist Two",
              title: "Duplicate Copy",
              oldPath: "/Old/Music/dup.flac",
              sizeBytes: 2222,
              candidatePaths: ["/New/Music/1/dup.flac", "/New/Music/2/dup.flac"],
              reason: "Multiple identical audio files matched in moved folder",
            },
          ],
          unverifiable: [
            {
              assetId: "asset-4",
              recordingId: "rec-4",
              artist: "Artist Four",
              title: "No Checksum Track",
              oldPath: "/Old/Music/nohash.flac",
              sizeBytes: 4444,
              candidatePaths: ["/New/Music/nohash.flac"],
              reason: "Found in moved folder, but cannot be verified automatically (no recorded checksum or size)",
            },
          ],
          notFound: [
            {
              assetId: "asset-3",
              recordingId: "rec-3",
              artist: "Artist Three",
              title: "Missing Forever",
              oldPath: "/Old/Music/gone.flac",
              sizeBytes: 3333,
            },
          ],
          scanTruncated: false,
        },
        onChooseFolder,
        onApply,
        onClose,
      },
    });
    await tick();

    expect(target.textContent).toContain("1 relinkable, 1 ambiguous (skipped), 1 unverifiable (skipped), 1 not found.");
    expect(target.textContent).toContain("Duplicate Copy");
    expect(target.textContent).toContain("/New/Music/1/dup.flac, /New/Music/2/dup.flac");
    expect(target.textContent).toContain("No Checksum Track");
    expect(target.textContent).toContain("/New/Music/nohash.flac");
    expect(target.textContent).toContain("Missing Forever");

    const buttons = [...target.querySelectorAll("button")];
    const applyButton = buttons.find((button) => button.textContent?.includes("Apply relink (1)"));
    const cancelButton = buttons.find((button) => button.textContent?.includes("Cancel"));
    expect(applyButton).toBeTruthy();
    expect(cancelButton).toBeTruthy();

    applyButton!.click();
    await tick();
    expect(onApply).toHaveBeenCalledTimes(1);

    cancelButton!.click();
    await tick();
    expect(onClose).toHaveBeenCalledTimes(1);

    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(onClose).toHaveBeenCalledTimes(2);

    unmount(component);
    target.remove();
  });
});
