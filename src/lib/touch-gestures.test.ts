// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { dragToDismiss, touchGestures } from "./touch-gestures";

function pointer(type: string, target: Element, x: number, y: number, pointerType = "touch") {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y });
  Object.assign(event, { pointerId: 1, pointerType });
  target.dispatchEvent(event);
}

describe("touchGestures", () => {
  afterEach(() => { vi.useRealTimers(); document.body.innerHTML = ""; });

  it("fires swipe right and left past the threshold and follows the finger", () => {
    const node = document.createElement("li"); document.body.append(node);
    const right = vi.fn(), left = vi.fn();
    touchGestures(node, { onSwipeRight: right, onSwipeLeft: left });
    pointer("pointerdown", node, 100, 100); pointer("pointermove", node, 150, 102);
    expect(node.style.getPropertyValue("--swipe-x")).toBe("50px");
    pointer("pointermove", node, 200, 104); pointer("pointerup", node, 200, 104);
    expect(right).toHaveBeenCalledTimes(1);
    expect(node.style.getPropertyValue("--swipe-x")).toBe("");
    pointer("pointerdown", node, 200, 100); pointer("pointermove", node, 120, 100); pointer("pointerup", node, 120, 100);
    expect(left).toHaveBeenCalledTimes(1);
  });

  it("ignores short swipes, vertical scrolls and mouse input", () => {
    const node = document.createElement("li"); document.body.append(node);
    const right = vi.fn();
    touchGestures(node, { onSwipeRight: right });
    pointer("pointerdown", node, 100, 100); pointer("pointermove", node, 140, 100); pointer("pointerup", node, 140, 100);
    pointer("pointerdown", node, 100, 100); pointer("pointermove", node, 160, 200); pointer("pointerup", node, 160, 200);
    pointer("pointerdown", node, 100, 100, "mouse"); pointer("pointermove", node, 300, 100, "mouse"); pointer("pointerup", node, 300, 100, "mouse");
    expect(right).not.toHaveBeenCalled();
  });

  it("long press fires once and swallows the click that follows", () => {
    vi.useFakeTimers();
    const node = document.createElement("li"); document.body.append(node);
    const long = vi.fn(), click = vi.fn();
    node.addEventListener("click", click);
    touchGestures(node, { onLongPress: long });
    pointer("pointerdown", node, 50, 60);
    vi.advanceTimersByTime(600);
    expect(long).toHaveBeenCalledWith({ x: 50, y: 60 });
    pointer("pointerup", node, 50, 60);
    node.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(click).not.toHaveBeenCalled();
    vi.advanceTimersByTime(600); // the tap-through guard expires
    node.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(click).toHaveBeenCalledTimes(1);
  });

  it("moving cancels the long press", () => {
    vi.useFakeTimers();
    const node = document.createElement("li"); document.body.append(node);
    const long = vi.fn();
    touchGestures(node, { onLongPress: long });
    pointer("pointerdown", node, 50, 60); pointer("pointermove", node, 50, 100);
    vi.advanceTimersByTime(800);
    expect(long).not.toHaveBeenCalled();
  });

  it("respects accepts()", () => {
    const node = document.createElement("li"); const input = document.createElement("input"); node.append(input); document.body.append(node);
    const right = vi.fn();
    touchGestures(node, { onSwipeRight: right, accepts: target => !(target instanceof Element && target.closest("input")) });
    pointer("pointerdown", input, 100, 100); pointer("pointermove", input, 200, 100); pointer("pointerup", input, 200, 100);
    expect(right).not.toHaveBeenCalled();
  });
});

describe("dragToDismiss", () => {
  it("dismisses after a long enough downward drag and snaps back otherwise", () => {
    const sheet = document.createElement("div"); sheet.className = "sheet";
    const handle = document.createElement("div"); sheet.append(handle); document.body.append(sheet);
    const dismiss = vi.fn();
    dragToDismiss(handle, { onDismiss: dismiss, sheetSelector: ".sheet" });
    pointer("pointerdown", handle, 10, 10); pointer("pointermove", handle, 10, 60);
    expect(sheet.style.getPropertyValue("--sheet-y")).toBe("50px");
    pointer("pointerup", handle, 10, 60);
    expect(dismiss).not.toHaveBeenCalled();
    expect(sheet.style.getPropertyValue("--sheet-y")).toBe("");
    pointer("pointerdown", handle, 10, 10); pointer("pointermove", handle, 10, 140); pointer("pointerup", handle, 10, 140);
    expect(dismiss).toHaveBeenCalledTimes(1);
  });
});
