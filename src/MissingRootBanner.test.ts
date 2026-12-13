// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import MissingRootBanner from "./MissingRootBanner.svelte";

describe("MissingRootBanner", () => {
  it("renders the F1 missing-root message and wires locate, show missing, and dismiss actions", async () => {
    const onLocate = vi.fn();
    const onShowMissing = vi.fn();
    const onDismiss = vi.fn();
    const target = document.createElement("div");
    document.body.append(target);
    const component = mount(MissingRootBanner, {
      target,
      props: {
        root: "/home/tester/Music/dj",
        onLocate,
        onShowMissing,
        onDismiss,
      },
    });
    await tick();

    expect(target.textContent).toContain("Many downloaded files are missing from /home/tester/Music/dj.");
    const buttons = [...target.querySelectorAll("button")];
    const locateButton = buttons.find(button => button.textContent?.includes("Locate moved folder"));
    const showMissingButton = buttons.find(button => button.textContent?.includes("Show missing"));
    const dismissButton = buttons.find(button => button.textContent?.includes("Dismiss"));
    expect(locateButton).toBeTruthy();
    expect(showMissingButton).toBeTruthy();
    expect(dismissButton).toBeTruthy();

    locateButton!.click();
    showMissingButton!.click();
    dismissButton!.click();
    await tick();

    expect(onLocate).toHaveBeenCalledTimes(1);
    expect(onShowMissing).toHaveBeenCalledTimes(1);
    expect(onDismiss).toHaveBeenCalledTimes(1);

    unmount(component);
    target.remove();
  });

  it("never renders an empty folder name", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const component = mount(MissingRootBanner, { target, props: { root: "  ", onLocate: vi.fn(), onShowMissing: vi.fn(), onDismiss: vi.fn() } });
    await tick();
    expect(target.textContent).toContain("missing from a folder.");
    expect(target.textContent).not.toContain("missing from .");
    unmount(component);
  });
});
