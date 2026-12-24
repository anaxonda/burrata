// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { keepDocumentAtTop } from "./viewport-reset";

afterEach(() => { vi.useRealTimers(); document.body.replaceChildren(); });

describe("keeping the document at the top", () => {
  it("scrolls back after a resize, but not while typing", () => {
    vi.useFakeTimers();
    const scrollTo = vi.spyOn(window, "scrollTo").mockImplementation(() => {});
    Object.defineProperty(window, "scrollY", { value: 60, configurable: true });
    const stop = keepDocumentAtTop();
    window.dispatchEvent(new Event("resize"));
    vi.advanceTimersByTime(200);
    expect(scrollTo).toHaveBeenCalledWith(0, 0);
    scrollTo.mockClear();
    document.body.append(document.createElement("input"));
    document.querySelector("input")!.focus();
    window.dispatchEvent(new Event("resize"));
    vi.advanceTimersByTime(200);
    expect(scrollTo).not.toHaveBeenCalled();
    stop();
  });
});
