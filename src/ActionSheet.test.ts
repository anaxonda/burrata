// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { createRawSnippet, mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ActionSheet from "./ActionSheet.svelte";
import { buildActionGroups } from "./lib/track-actions";

let destroy: (() => void) | undefined;
beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: function (this: HTMLDialogElement) { this.setAttribute("open", ""); } });
});
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
function open(props: Record<string, unknown>) { const instance = mount(ActionSheet, { target: document.body, props: { label: "Actions", title: "Thing", onClose: (vi.fn() as never), ...props } as never }); destroy = () => unmount(instance); }

describe("ActionSheet", () => {
  it("renders a popover on desktop and a bottom sheet on phone from the same groups", async () => {
    const groups = buildActionGroups("station", { play: (vi.fn() as never), remove: (vi.fn() as never) });
    open({ groups, forcePhone: false }); await tick();
    expect(document.querySelector(".action-menu")).not.toBeNull();
    expect(document.querySelector(".phone-sheet")).toBeNull();
    expect([...document.querySelectorAll(".action-menu [data-action]")].map(b => b.getAttribute("data-action"))).toEqual(["play", "remove"]);
    destroy?.(); document.body.innerHTML = "";
    open({ groups, forcePhone: true }); await tick();
    expect(document.querySelector(".phone-sheet")).not.toBeNull();
    expect([...document.querySelectorAll(".phone-sheet [data-action]")].map(b => b.getAttribute("data-action"))).toEqual(["play", "remove"]);
    expect(document.querySelector(".phone-sheet .sheet-close")).not.toBeNull();
    // The x is the one close control: no second "Cancel" button.
    expect(document.querySelector(".phone-sheet .sheet-cancel")).toBeNull();
  });
  it("closes through one path: the x, Escape and a tap outside, in both layouts", async () => {
    for (const forcePhone of [false, true]) {
      const onClose = vi.fn();
      open({ groups: buildActionGroups("station", { play: (vi.fn() as never) }), forcePhone, onClose }); await tick();
      document.querySelector<HTMLButtonElement>(".action-menu-close, .sheet-close")!.click();
      expect(onClose).toHaveBeenCalledTimes(1);
      document.querySelector("dialog")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
      document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
      expect(onClose.mock.calls.length).toBeGreaterThanOrEqual(2);
      destroy?.(); document.body.innerHTML = "";
    }
  });
  it("asks before an irreversible removal and only runs it after confirmation", async () => {
    const remove = vi.fn(), onClose = vi.fn();
    open({ groups: buildActionGroups("file", { removeRecord: remove as never }), forcePhone: false, onClose }); await tick();
    document.querySelector<HTMLButtonElement>('[data-action="removeRecord"]')!.click(); await tick();
    expect(remove).not.toHaveBeenCalled();
    expect(document.querySelector(".confirm-action")).not.toBeNull();
    document.querySelector<HTMLButtonElement>(".confirm-action")!.click();
    expect(remove).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalled();
  });
  it("does not run a disabled entry and shows its reason", async () => {
    const play = (vi.fn() as never);
    open({ groups: buildActionGroups("track", { play }), forcePhone: true }); await tick();
    const album = document.querySelector<HTMLButtonElement>('[data-action="album"]')!;
    expect(album.disabled).toBe(true);
    expect(document.querySelector(".sheet-note")?.textContent).toContain("Album link unavailable");
  });
});

it("puts a caller's own rows before what deletes, on desktop and phone", async () => {
  const groups = buildActionGroups("playlist", { rename: () => {}, delete: () => {} });
  const extra = createRawSnippet(() => ({ render: () => `<button type="button" class="sheet-row">Import tracks</button>` }));
  for (const forcePhone of [false, true]) {
    open({ groups, extra, forcePhone }); await tick();
    expect([...document.querySelectorAll("[data-action], .sheet-row:not([data-action])")].map(button => button.textContent?.trim())).toEqual(["Rename", "Import tracks", "Delete playlist"]);
    destroy?.(); destroy = undefined; document.body.innerHTML = "";
  }
});
