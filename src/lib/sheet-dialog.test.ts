// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { sheetDialog } from "./sheet-dialog";
import * as phone from "./phone.svelte";

afterEach(() => { vi.restoreAllMocks(); document.body.innerHTML = ""; });
function open(onPhone: boolean) {
  vi.spyOn(phone, "isPhone").mockReturnValue(onPhone);
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
  document.body.innerHTML = "<dialog><header><h2>Title</h2><button>x</button></header><p>Body</p></dialog>";
  const dialog = document.querySelector("dialog")!, close = vi.fn();
  return { dialog, close, action: sheetDialog(dialog, close) };
}
function pull(from: Element, by: number) {
  for (const [type, clientY] of [["pointerdown", 100], ["pointermove", 100 + by], ["pointerup", 100 + by]] as const) {
    from.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, clientY }), { pointerId: 1, pointerType: "touch" }));
  }
}

it("closes on a pull down of the title on a phone, not on a short one, a button or the body", () => {
  const { dialog, close, action } = open(true);
  expect(dialog.classList.contains("pull-sheet")).toBe(true);
  pull(dialog.querySelector("h2")!, 30);
  pull(dialog.querySelector("p")!, 200);
  pull(dialog.querySelector("button")!, 200);
  expect(close).not.toHaveBeenCalled();
  pull(dialog.querySelector("h2")!, 100);
  expect(close).toHaveBeenCalledOnce();
  expect(dialog.style.translate).toBe("");
  action.destroy();
});

it("stays an ordinary dialog on desktop", () => {
  const { dialog, close, action } = open(false);
  pull(dialog.querySelector("h2")!, 100);
  expect(dialog.classList.contains("pull-sheet")).toBe(false);
  expect(close).not.toHaveBeenCalled();
  action.destroy();
});
