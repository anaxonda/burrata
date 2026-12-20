// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SeekMarkers from "./SeekMarkers.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(SeekMarkers, { target, props: { duration: 200, ...props } as never });
  destroy = () => unmount(instance);
  for (let i = 0; i < 6; i++) await Promise.resolve(); await tick();
  return target;
}
const marks = [20, 100, 101, 180].map((p, i) => ({ id: `b${i}`, name: `Mark ${i}`, note: "", positionSeconds: p }));
const notes = [{ id: "n1", positionSeconds: 50, body: "Remember this" }] as never;
const detections = [{ title: "Song", artist: "Artist", detectedAtSeconds: 30, capturedStartSeconds: 40, capturedEndSeconds: 60, observedAt: "2026-01-01T00:00:00Z" }] as never;

describe("SeekMarkers (shared by the playback bar and the beat grid)", () => {
  it("interactive: bookmarks, notes and detection spans positioned in percent of the duration; clicking seeks", async () => {
    const onSeek = vi.fn();
    const t = await render({ bookmarks: marks, noteAnchors: notes, detections, onSeek });
    const buttons = [...t.querySelectorAll<HTMLButtonElement>(".bookmark-marker")];
    expect(buttons).toHaveLength(4);
    expect(buttons[0]!.style.left).toBe("10%");
    expect(buttons[0]!.getAttribute("aria-label")).toBe("Bookmark Mark 0 at 0:20");
    buttons[1]!.click(); expect(onSeek).toHaveBeenCalledWith(100);
    const note = t.querySelector<HTMLButtonElement>(".note-anchor")!;
    expect(note.style.left).toBe("25%"); note.click(); expect(onSeek).toHaveBeenLastCalledWith(50);
    const span = t.querySelector<HTMLElement>(".detection-marker")!;
    expect(span.style.left).toBe("20%"); expect(span.style.width).toBe("10%");
  });
  it("interactive: right click asks for the bookmark menu, a cluster asks for the list", async () => {
    const onBookmarkRequest = vi.fn();
    const t = await render({ bookmarks: marks, onBookmarkRequest });
    t.querySelectorAll<HTMLButtonElement>(".bookmark-marker")[0]!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 5, clientY: 6 }));
    expect(onBookmarkRequest).toHaveBeenCalledWith({ kind: "bookmark", bookmark: marks[0], anchor: { x: 5, y: 6 } });
  });
  it("passive (beat grid): the same markers as non-interactive dots and glyphs, in pixels when the grid scrolls", async () => {
    const t = await render({ interactive: false, pps: 10, bookmarks: marks, noteAnchors: notes, detections, accent: "#ff0066" });
    expect(t.querySelectorAll("button")).toHaveLength(0);
    const dots = [...t.querySelectorAll<HTMLElement>(".mk-dot")];
    expect(dots).toHaveLength(4); expect(dots[0]!.style.left).toBe("200px"); expect(dots[3]!.style.left).toBe("1800px");
    expect(t.querySelector<HTMLElement>(".mk-note")!.style.left).toBe("500px");
    const span = t.querySelector<HTMLElement>(".detection-marker")!;
    expect(span.style.left).toBe("400px"); expect(span.style.width).toBe("200px");
    expect(t.querySelector<HTMLElement>(".seek-markers")!.style.getPropertyValue("--mk-accent")).toBe("#ff0066");
  });
  it("passive without pps (whole track): percent positions", async () => {
    const t = await render({ interactive: false, bookmarks: marks });
    expect(t.querySelectorAll<HTMLElement>(".mk-dot")[0]!.style.left).toBe("10%");
  });
  it("draws nothing without a timeline and ignores bookmarks outside it", async () => {
    expect((await render({ duration: 0, bookmarks: marks })).querySelector(".seek-markers")).toBeNull();
    destroy?.(); const t = await render({ bookmarks: [{ id: "x", name: "far", note: "", positionSeconds: 900 }] });
    expect(t.querySelectorAll(".bookmark-marker")).toHaveLength(0);
  });
});
