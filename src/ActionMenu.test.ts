// @vitest-environment jsdom
// @ts-expect-error Exercise the same browser runtime as the app.
import { createRawSnippet, mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ActionMenu from "./ActionMenu.svelte";

let dispose: (() => void) | undefined;
let originalShowModal: PropertyDescriptor | undefined;
beforeEach(() => {
  originalShowModal = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "showModal");
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.setAttribute("open", ""); } });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("innerWidth", 420); vi.stubGlobal("innerHeight", 700);
});
afterEach(() => {
  dispose?.(); dispose = undefined;
  document.body.innerHTML = "";
  if (originalShowModal) Object.defineProperty(HTMLDialogElement.prototype, "showModal", originalShowModal);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  vi.unstubAllGlobals(); vi.restoreAllMocks();
});
const content = () => createRawSnippet(() => ({ render: () => '<button class="primary-action">Run action</button>' }));

describe("shared action menu frame", () => {
  it("opens at the pressed button when a keyboard activation gave no point", async () => {
    const trigger = document.body.appendChild(document.createElement("button"));
    trigger.getBoundingClientRect = () => ({ left: 360, right: 396, top: 200, bottom: 236, width: 36, height: 36, x: 360, y: 200, toJSON: () => ({}) });
    trigger.focus();
    const instance = mount(ActionMenu, { target: document.body, props: { label: "Row actions", anchor: { x: 0, y: 0 }, onClose: vi.fn(), children: content() } });
    dispose = () => unmount(instance); await tick();
    const dialog = document.querySelector<HTMLDialogElement>(".action-menu")!;
    // Right edges aligned, just below the button.
    expect(Number.parseFloat(dialog.style.left)).toBe(396 - 320);
    expect(Number.parseFloat(dialog.style.top)).toBe(244);
  });

  it("clamps a point-anchored menu to the viewport and the supplied expanded player height", async () => {
    const instance = mount(ActionMenu, { target: document.body, props: { label: "Shared actions", title: "A title", anchor: { x: 410, y: 690 }, playerHeight: 140, onClose: vi.fn(), children: content() } });
    dispose = () => unmount(instance); await tick();
    const dialog = document.querySelector<HTMLDialogElement>(".action-menu")!;
    expect(dialog.open).toBe(true);
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(Number.parseFloat(dialog.style.left)).toBeGreaterThanOrEqual(8);
    expect(Number.parseFloat(dialog.style.left)).toBeLessThanOrEqual(92);
    expect(Number.parseFloat(dialog.style.top)).toBeGreaterThanOrEqual(8);
    expect(Number.parseFloat(dialog.style.top)).toBeLessThanOrEqual(312);
    expect(dialog.style.getPropertyValue("--menu-player-height")).toBe("140px");
    expect(document.activeElement?.textContent).toBe("Run action");
  });

  it("restores the opener after Escape but preserves focus moved outside before layout dismissal", async () => {
    const opener = document.createElement("button"), sentinel = document.createElement("button");
    document.body.append(opener, sentinel); opener.focus();
    const onClose = vi.fn();
    let instance = mount(ActionMenu, { target: document.body, props: { label: "Queue actions", role: "menu", onClose, children: content() } });
    dispose = () => unmount(instance); await tick();
    const action = document.querySelector<HTMLButtonElement>(".primary-action")!;
    action.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(onClose).toHaveBeenCalledOnce();
    unmount(instance); dispose = undefined;
    expect(document.activeElement).toBe(opener);
    instance = mount(ActionMenu, { target: document.body, props: { label: "Queue actions", onClose, children: content() } });
    dispose = () => unmount(instance); await tick(); sentinel.focus();
    window.dispatchEvent(new Event("resize"));
    expect(onClose).toHaveBeenCalledTimes(2);
    unmount(instance); dispose = undefined;
    expect(document.activeElement).toBe(sentinel);
  });

  it("keeps internal scrolling open and dismisses on outside scrolling", async () => {
    const onClose = vi.fn();
    const instance = mount(ActionMenu, { target: document.body, props: { label: "Shared actions", onClose, children: content() } });
    dispose = () => unmount(instance); await tick();
    document.querySelector(".action-menu")!.dispatchEvent(new Event("scroll"));
    expect(onClose).not.toHaveBeenCalled();
    window.dispatchEvent(new Event("scroll"));
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("keeps a source disclosure in the keyboard focus loop", async () => {
    const children = createRawSnippet(() => ({
      render: () => `<div>
        <a href="https://example.test/">Open source</a>
        <details><summary>Sources and editions</summary><details open><summary>Nested sources</summary><button>Closed source action</button></details></details>
        <details><summary tabindex="-1">Skipped</summary></details>
        <details hidden><summary>Hidden</summary></details>
        <details aria-hidden="true"><summary>Aria hidden</summary></details>
        <div inert><button>Inert action</button></div>
        <button disabled>Disabled action</button>
      </div>`,
    }));
    const instance = mount(ActionMenu, { target: document.body, props: { label: "Artist actions", title: "Artist", onClose: vi.fn(), children } });
    dispose = () => unmount(instance);
    await tick();

    const dialog = document.querySelector<HTMLDialogElement>(".action-menu")!;
    const source = dialog.querySelector<HTMLAnchorElement>("a")!;
    const disclosure = dialog.querySelector<HTMLElement>("summary")!;
    const close = dialog.querySelector("header button")!;
    for (const element of [source, ...dialog.querySelectorAll("summary, button")]) {
      vi.spyOn(element, "getClientRects").mockReturnValue([new DOMRect(0, 0, 40, 20)] as unknown as DOMRectList);
    }
    source.focus();
    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    source.dispatchEvent(tab);
    expect(tab.defaultPrevented).toBe(false);
    source.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(disclosure);
    disclosure.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(close);
    close.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(disclosure);
    for (const [key, expected] of [["Home", source], ["End", disclosure], ["ArrowDown", source], ["ArrowUp", disclosure]] as const) {
      document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
      expect(document.activeElement).toBe(expected);
    }
    disclosure.closest("details")!.open = true;
    const nestedAction = [...dialog.querySelectorAll("button")].find(button => button.textContent === "Closed source action")!;
    disclosure.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(nestedAction);
  });
});
