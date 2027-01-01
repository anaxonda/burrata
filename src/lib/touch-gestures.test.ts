// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { SWIPE_START, dragToDismiss, pullToRefresh, swipeUp, touchGestures } from "./touch-gestures";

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
    expect(node.style.getPropertyValue("--swipe-x")).toBe("26px");
    pointer("pointermove", node, 200, 104); pointer("pointerup", node, 200, 104);
    expect(right).toHaveBeenCalledTimes(1);
    expect(node.style.getPropertyValue("--swipe-x")).toBe("");
    pointer("pointerdown", node, 200, 100); pointer("pointermove", node, 120, 100); pointer("pointerup", node, 120, 100);
    expect(left).toHaveBeenCalledTimes(1);
  });

  it("a tap with finger drift does not slide the row and still counts as a tap", () => {
    const node = document.createElement("li"); document.body.append(node);
    const right = vi.fn(), tap = vi.fn();
    node.addEventListener("click", tap);
    touchGestures(node, { onSwipeRight: right, onSwipeLeft: vi.fn(), onLongPress: vi.fn() });
    for (const drift of [8, 14, 20, SWIPE_START - 1]) {
      pointer("pointerdown", node, 100, 100);
      pointer("pointermove", node, 100 + drift, 101);
      expect(node.style.getPropertyValue("--swipe-x")).toBe("");
      expect(node.dataset.swipe).toBeUndefined();
      pointer("pointerup", node, 100 + drift, 101);
      node.click();
    }
    expect(tap).toHaveBeenCalledTimes(4);
    expect(right).not.toHaveBeenCalled();
  });

  it("a deliberate swipe starts from zero, with no jump when it leaves the dead zone", () => {
    const node = document.createElement("li"); document.body.append(node);
    touchGestures(node, { onSwipeRight: vi.fn() });
    pointer("pointerdown", node, 100, 100);
    pointer("pointermove", node, 100 + SWIPE_START, 100);
    expect(node.style.getPropertyValue("--swipe-x")).toBe("0px");
    pointer("pointermove", node, 100 + SWIPE_START + 10, 100);
    expect(node.style.getPropertyValue("--swipe-x")).toBe("10px");
    expect(node.dataset.swipe).toBe("right");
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
    expect(long).toHaveBeenCalledWith(expect.objectContaining({ x: 50, y: 60, rect: expect.anything() }));
    pointer("pointerup", node, 50, 60);
    node.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(click).not.toHaveBeenCalled();
    node.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(click).toHaveBeenCalledTimes(1);
  });

  it("guards the release onto a new menu after the original action is destroyed", () => {
    vi.useFakeTimers();
    const origin = document.createElement("button");
    const item = document.createElement("button");
    const select = vi.fn();
    item.addEventListener("click", select);
    const action = touchGestures(origin, { onLongPress: () => {
      action.destroy();
      origin.replaceWith(item);
    } });
    document.body.append(origin);
    pointer("pointerdown", origin, 50, 60);
    vi.advanceTimersByTime(1_500);
    expect(origin.isConnected).toBe(false);
    pointer("pointerup", item, 50, 60);
    const releaseClick = new MouseEvent("click", { bubbles: true, cancelable: true });
    item.dispatchEvent(releaseClick);
    expect(releaseClick.defaultPrevented).toBe(true);
    expect(select).not.toHaveBeenCalled();

    pointer("pointerdown", item, 50, 60);
    pointer("pointerup", item, 50, 60);
    item.click();
    expect(select).toHaveBeenCalledOnce();
  });

  it("lets a fresh tap through when the long-press release emitted no click", () => {
    vi.useFakeTimers();
    const origin = document.createElement("button");
    const target = document.createElement("button");
    const open = vi.fn(), activate = vi.fn();
    origin.addEventListener("click", open);
    target.addEventListener("click", activate);
    const action = touchGestures(origin, { onLongPress: vi.fn() });
    document.body.append(origin, target);
    pointer("pointerdown", origin, 50, 60);
    vi.advanceTimersByTime(600);
    pointer("pointerup", origin, 50, 60);
    vi.advanceTimersByTime(275);

    pointer("pointerdown", target, 120, 80);
    pointer("pointerup", target, 120, 80);
    target.click();
    expect(activate).toHaveBeenCalledOnce();

    // The next separate press may also be a mouse click on the original node.
    pointer("pointerdown", origin, 50, 60, "mouse");
    pointer("pointerup", origin, 50, 60, "mouse");
    origin.click();
    expect(open).toHaveBeenCalledOnce();
    action.destroy();
  });

  it.each(["keyboard", "expiry"] as const)("clears stale long-press state after %s even without a release click", ending => {
    vi.useFakeTimers();
    const origin = document.createElement("button");
    const activate = vi.fn();
    origin.addEventListener("click", activate);
    const action = touchGestures(origin, { onLongPress: vi.fn() });
    document.body.append(origin);
    pointer("pointerdown", origin, 50, 60);
    vi.advanceTimersByTime(600);
    pointer("pointerup", origin, 50, 60);
    if (ending === "keyboard") origin.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    else vi.advanceTimersByTime(451);
    origin.click();
    expect(activate).toHaveBeenCalledOnce();
    action.destroy();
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

  it("a short tap on the handle is not captured, so the close button still receives its click", () => {
    const sheet = document.createElement("div"); sheet.className = "sheet";
    const handle = document.createElement("div"); const button = document.createElement("button"); handle.append(button); sheet.append(handle); document.body.append(sheet);
    const capture = vi.fn(); handle.setPointerCapture = capture;
    const dismiss = vi.fn(); const clicked = vi.fn();
    button.addEventListener("click", clicked);
    dragToDismiss(handle, { onDismiss: dismiss, sheetSelector: ".sheet" });
    pointer("pointerdown", button, 10, 10); pointer("pointerup", button, 10, 12);
    button.click();
    expect(capture).not.toHaveBeenCalled();
    expect(dismiss).not.toHaveBeenCalled();
    expect(clicked).toHaveBeenCalledTimes(1);
    expect(sheet.style.getPropertyValue("--sheet-y")).toBe("");
  });

  it("a tap that drifted past the slop (so the click is retargeted) still counts through onTap", () => {
    const sheet = document.createElement("div"); sheet.className = "sheet";
    const handle = document.createElement("div"); sheet.append(handle); document.body.append(sheet);
    handle.setPointerCapture = vi.fn();
    const dismiss = vi.fn(), tap = vi.fn();
    dragToDismiss(handle, { onDismiss: dismiss, sheetSelector: ".sheet", onTap: tap });
    pointer("pointerdown", handle, 10, 10); pointer("pointermove", handle, 10, 22); pointer("pointerup", handle, 10, 22);
    expect(tap).toHaveBeenCalledTimes(1);
    expect(dismiss).not.toHaveBeenCalled();
    pointer("pointerdown", handle, 10, 10); pointer("pointermove", handle, 10, 70); pointer("pointerup", handle, 10, 70);
    expect(tap).toHaveBeenCalledTimes(1);
  });
});

function touch(type: string, target: Element, y: number, x = 100) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  const point = { clientX: x, clientY: y };
  Object.assign(event, { touches: type === "touchend" ? [] : [point], changedTouches: [point] });
  target.dispatchEvent(event);
}

describe("swipeUp and pullToRefresh", () => {
  afterEach(() => { document.body.innerHTML = ""; });

  it("swipe up fires once past the distance and ignores mouse and sideways drags", () => {
    const node = document.createElement("footer"); document.body.append(node);
    const up = vi.fn();
    swipeUp(node, { onSwipeUp: up });
    pointer("pointerdown", node, 100, 300); pointer("pointermove", node, 100, 280); pointer("pointerup", node, 100, 280);
    pointer("pointerdown", node, 100, 300); pointer("pointermove", node, 180, 270); pointer("pointerup", node, 180, 270);
    pointer("pointerdown", node, 100, 300, "mouse"); pointer("pointermove", node, 100, 100, "mouse"); pointer("pointerup", node, 100, 100, "mouse");
    expect(up).not.toHaveBeenCalled();
    pointer("pointerdown", node, 100, 300); pointer("pointermove", node, 100, 240); pointer("pointermove", node, 100, 200); pointer("pointerup", node, 100, 200);
    expect(up).toHaveBeenCalledTimes(1);
  });

  it("pull to refresh fires after a long enough pull from the top, not when scrolled or pulled sideways", () => {
    const page = document.createElement("main"); const list = document.createElement("div");
    page.append(list); document.body.append(page);
    const refresh = vi.fn();
    pullToRefresh(page, { onRefresh: refresh });
    touch("touchstart", list, 100); touch("touchmove", list, 150); touch("touchend", list, 150);
    expect(refresh).not.toHaveBeenCalled();
    touch("touchstart", list, 100); touch("touchmove", list, 220); touch("touchend", list, 220);
    expect(refresh).toHaveBeenCalledTimes(1);
    touch("touchstart", list, 100, 100); touch("touchmove", list, 140, 300); touch("touchend", list, 260, 300);
    expect(refresh).toHaveBeenCalledTimes(1);
  });
});

it("disables swipe-up after expanding the mini-player and suppresses the opening tap", () => {
  const footer = document.createElement("footer");
  const onSwipeUp = vi.fn(), tap = vi.fn();
  footer.addEventListener("click", tap);
  const action = swipeUp(footer, { onSwipeUp });
  for (const enabled of [true, false]) {
    action.update({ onSwipeUp, enabled });
    pointer("pointerdown", footer, 50, 140);
    pointer("pointermove", footer, 50, 60);
    pointer("pointerup", footer, 50, 60);
    footer.click();
  }
  expect(onSwipeUp).toHaveBeenCalledOnce();
  expect(tap).toHaveBeenCalledOnce();
  action.destroy();
});
