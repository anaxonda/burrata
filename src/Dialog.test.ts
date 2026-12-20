// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import DialogHarness from "./DialogHarness.svelte";
import { answerConfirm, confirmDialog, confirmState } from "./lib/confirm.svelte";
import ConfirmHost from "./ConfirmHost.svelte";
import * as backStack from "./lib/back-stack";

let component: unknown;
beforeEach(() => { Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: function (this: HTMLDialogElement) { this.setAttribute("open", ""); } }); });
afterEach(() => { if (component) unmount(component); component = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });

describe("Dialog", () => {
  it("closes on Escape (cancel), the close button and the Back layer", async () => {
    let closer: (() => void) | undefined;
    vi.spyOn(backStack, "pushLayer").mockImplementation((close: () => void) => { closer = close; return () => {}; });
    const onClose = vi.fn();
    component = mount(DialogHarness, { target: document.body, props: { onClose } });
    await tick();
    const dialog = document.querySelector("dialog")!;
    expect(dialog.getAttribute("aria-labelledby")).toBeTruthy();
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    expect(onClose).toHaveBeenCalledTimes(1);
    closer!();
    expect(onClose).toHaveBeenCalledTimes(2);
    document.querySelector<HTMLButtonElement>(".app-dialog-close")!.click();
    expect(onClose).toHaveBeenCalledTimes(3);
  });
});

describe("confirmDialog", () => {
  it("resolves true on confirm, false on Escape, and queues a second request", async () => {
    vi.spyOn(backStack, "pushLayer").mockImplementation(() => () => {});
    component = mount(ConfirmHost, { target: document.body });
    const first = confirmDialog("Remove it?", { confirmLabel: "Remove" });
    const second = confirmDialog("Another?");
    await tick();
    expect(document.body.textContent).toContain("Remove it?");
    [...document.querySelectorAll("button")].find(b => b.textContent === "Remove")!.click();
    await expect(first).resolves.toBe(true);
    await tick();
    expect(document.body.textContent).toContain("Another?");
    document.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
    await expect(second).resolves.toBe(false);
    await tick();
    expect(confirmState.current).toBeNull();
    answerConfirm(true);
  });

  it("offers an extra button that runs its action and closes without confirming", async () => {
    vi.spyOn(backStack, "pushLayer").mockImplementation(() => () => {});
    component = mount(ConfirmHost, { target: document.body });
    const run = vi.fn();
    const answer = confirmDialog("Delete everything?", { confirmLabel: "Delete", danger: true, extra: { label: "Export first…", run } });
    await tick();
    [...document.querySelectorAll("button")].find(b => b.textContent === "Export first…")!.click();
    await expect(answer).resolves.toBe(false);
    expect(run).toHaveBeenCalledTimes(1);
  });
});
