// @vitest-environment jsdom
// @ts-expect-error Use the browser runtime in jsdom
import { createRawSnippet, mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SharingSheet from "./SharingSheet.svelte";
import { answerConfirm, confirmState } from "./lib/confirm.svelte";

let instance: unknown;
const settle = async () => { await new Promise((done) => setTimeout(done, 0)); await tick(); };
beforeEach(() => {
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true; };
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: query.includes("max-width: 600px") }));
});
afterEach(() => { unmount(instance); document.body.innerHTML = ""; vi.unstubAllGlobals(); });
async function render(dirty: boolean) {
  const onclose = vi.fn();
  instance = mount(SharingSheet, { target: document.body, props: { title: "Party roles", dirty, onclose, children: createRawSnippet(() => ({ render: () => "<p>rows</p>" })) } as never });
  await settle();
  const sheet = document.querySelector("dialog")!;
  sheet.getBoundingClientRect = () => ({ left: 0, right: 320, top: 200, bottom: 458 }) as DOMRect;
  return { onclose, sheet };
}
const ways: [string, (sheet: HTMLDialogElement) => void][] = [
  ["Escape", (sheet) => sheet.dispatchEvent(new Event("cancel", { cancelable: true }))],
  ["a tap outside", (sheet) => sheet.dispatchEvent(new MouseEvent("click", { clientX: 10, clientY: 50, bubbles: true }))],
  ["a pull down at the title", (sheet) => {
    for (const [type, clientY] of [["pointerdown", 210], ["pointermove", 300], ["pointermove", 380], ["pointerup", 380]] as const)
      sheet.querySelector("h3")!.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, clientY }), { pointerId: 5, pointerType: "touch" }));
  }],
];
it.each(ways)("closes on %s", async (_name, leave) => {
  const { onclose, sheet } = await render(false);
  leave(sheet);
  await settle();
  expect(onclose).toHaveBeenCalledOnce();
});
it.each(ways)("asks before %s drops unsaved edits", async (_name, leave) => {
  const { onclose, sheet } = await render(true);
  leave(sheet);
  await settle();
  expect(confirmState.current?.title).toBe("Discard changes?");
  answerConfirm(false);
  await settle();
  expect(onclose).not.toHaveBeenCalled();
  expect(sheet.style.getPropertyValue("--sheet-y")).toBe("");
  leave(sheet);
  await settle();
  answerConfirm(true);
  await settle();
  expect(onclose).toHaveBeenCalledOnce();
});
it("stays open for a tap inside", async () => {
  const { onclose, sheet } = await render(false);
  sheet.dispatchEvent(new MouseEvent("click", { clientX: 10, clientY: 300, bubbles: true }));
  await settle();
  expect(onclose).not.toHaveBeenCalled();
});
