// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { createRawSnippet, mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PhoneSheet from "./PhoneSheet.svelte";

let cleanup: (() => void) | undefined;
beforeEach(() => { HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true; }; });
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(expandable: boolean) {
  const onClose = vi.fn();
  const instance = mount(PhoneSheet, { target: document.body, props: { label: "Filter", title: "Filter", closeX: true, expandable, onClose, children: createRawSnippet(() => ({ render: () => "<p>rows</p>" })) } as never });
  cleanup = () => unmount(instance);
  const sheet = document.querySelector<HTMLElement>("dialog.phone-sheet")!;
  Object.defineProperty(sheet, "clientHeight", { value: 280, configurable: true });
  return { onClose, sheet };
}
async function pull(target: Element, ...ys: number[]) {
  const send = (type: string, clientY: number) => target.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, clientY }), { pointerId: 5, pointerType: "touch" }));
  send("pointerdown", ys[0]!);
  for (const y of ys.slice(1)) send("pointermove", y);
  await tick();
  const during = document.querySelector<HTMLElement>("dialog.phone-sheet")!.style.translate;
  send("pointerup", ys[ys.length - 1]!);
  await tick();
  return during;
}

it("closes a half-high sheet when its handle is pulled down, following the finger", async () => {
  const { onClose, sheet } = render(true);
  expect(await pull(sheet.querySelector(".sheet-handle")!, 300, 340, 400)).toBe("0 100px");
  expect(onClose).toHaveBeenCalledOnce();
});
it("goes from full to half height first, and closes on a long pull", async () => {
  const { onClose, sheet } = render(true), handle = sheet.querySelector(".sheet-handle")!;
  await pull(handle, 300, 200);
  expect(sheet.classList.contains("tall")).toBe(true);
  await pull(handle, 100, 180);
  expect(sheet.classList.contains("tall")).toBe(false);
  expect(onClose).not.toHaveBeenCalled();
  await pull(handle, 300, 200);
  await pull(handle, 100, 280);
  expect(onClose).toHaveBeenCalledOnce();
});
it("springs back after a short pull and still toggles on a tap", async () => {
  const { onClose, sheet } = render(true), handle = sheet.querySelector(".sheet-handle")!;
  await pull(handle, 300, 330);
  expect(sheet.style.translate).toBe("");
  await pull(handle, 300);
  expect(sheet.classList.contains("tall")).toBe(true);
  expect(onClose).not.toHaveBeenCalled();
});
it("can be pulled at the title of any sheet, but not at its buttons", async () => {
  const { onClose, sheet } = render(false);
  await pull(sheet.querySelector(".sheet-close")!, 300, 420);
  expect(onClose).not.toHaveBeenCalled();
  await pull(sheet.querySelector("h2")!, 300, 420);
  expect(onClose).toHaveBeenCalledOnce();
});
it("slides out before it closes, from where the finger let go", async () => {
  const animation: { onfinish?: () => void } = {};
  const { onClose, sheet } = render(true);
  const animate = vi.fn((_frames: Keyframe[]) => animation);
  Object.assign(sheet, { animate });
  await pull(sheet.querySelector(".sheet-handle")!, 300, 400);
  expect(animate.mock.calls[0]![0]).toEqual([{ translate: "0 100px" }, { translate: "0 100%" }]);
  sheet.querySelector<HTMLElement>(".sheet-close")!.click();
  expect(animate).toHaveBeenCalledOnce();
  expect(onClose).not.toHaveBeenCalled();
  animation.onfinish!();
  expect(onClose).toHaveBeenCalledOnce();
});
