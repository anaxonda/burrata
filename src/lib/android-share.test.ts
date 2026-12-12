// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { runSharedSearch, sanitizeSharedText } from "./android-share";

describe("Share to Burrata", () => {
  it("extracts a link, strips control characters and bounds the length", () => {
    expect(sanitizeSharedText("Listen: https://youtu.be/abc123 great\u0000song")).toBe("https://youtu.be/abc123");
    expect(sanitizeSharedText("plain\u0007 text")).toBe("plain  text");
    expect(sanitizeSharedText("x".repeat(9000)).length).toBeLessThanOrEqual(500);
    expect(sanitizeSharedText({})).toBe("");
  });

  it("fills the search box and submits once, without playing anything", async () => {
    document.body.innerHTML = `<form><input placeholder="Track, artist, album, video or set"/><button type="submit">Search</button></form>`;
    const submit = document.querySelector("button")!;
    const clicked = vi.fn();
    submit.addEventListener("click", (event) => { event.preventDefault(); clicked(); });
    expect(await runSharedSearch("https://example.org/track/1")).toBe(true);
    expect((document.querySelector("input") as HTMLInputElement).value).toBe("https://example.org/track/1");
    expect(clicked).toHaveBeenCalledTimes(1);
  });

  it("refuses empty or non-text shares", async () => {
    expect(await runSharedSearch("   ")).toBe(false);
    expect(await runSharedSearch(null)).toBe(false);
  });
});
