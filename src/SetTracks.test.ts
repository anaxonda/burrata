// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { chapterOrigin } from "./lib/chapter-origin";
import SetTracks from "./SetTracks.svelte";
import { mergeSetEntries, type SetTracksContext } from "./lib/set-tracks";
import type { Track } from "./lib/types";

const track = (extra: Partial<Track> = {}): Track => ({ id: "set-1", provider: "youtube", providerId: "set-1", sourceUrl: "", title: "Long Set", artist: "DJ", favorite: false, durationSeconds: 7200, provenance: {}, ...extra });
const observation = (title: string, artist: string, at: number) => ({ title, artist, detectedAtSeconds: at, capturedStartSeconds: at, capturedEndSeconds: at + 10, observedAt: "2026-12-01T00:00:00Z" });
let instance: ReturnType<typeof mount> | undefined;
afterEach(() => { if (instance) void unmount(instance); instance = undefined; document.body.innerHTML = ""; });
function render(context: SetTracksContext, t = track()) { instance = mount(SetTracks, { target: document.body, props: { track: t, context } }); return t; }

describe("SetTracks", () => {
  it("renders nothing (zero height) without entries, and asks for a lookup only for long rows", async () => {
    const request = vi.fn();
    render({ entries: () => [], request, play: vi.fn() });
    await tick();
    expect(document.body.querySelector(".set-tracks-badge")).toBeNull();
    expect(request).toHaveBeenCalledTimes(1);
    await unmount(instance!); instance = undefined;
    const short = vi.fn();
    render({ entries: () => [], request: short, play: vi.fn() }, track({ durationSeconds: 200 }));
    await tick();
    expect(short).not.toHaveBeenCalled();
  });
  it("never looks up or counts the parent on a long chapter row", async () => {
    const entries = vi.fn(() => mergeSetEntries([], [observation("Song", "Artist", 300)]));
    const request = vi.fn();
    render({ entries, request, play: vi.fn() }, track({ playbackRange: {
      parentTrackId: "parent", chapterId: "one", parentTitle: "Session", sourceUrl: "", startTime: 300, endTime: 3200,
    } }));
    await tick();
    expect(entries).not.toHaveBeenCalled();
    expect(request).not.toHaveBeenCalled();
    expect(document.querySelector(".set-tracks-badge")).toBeNull();
  });

  it("scrolls to the originating song, including if a saved chapter id changed", async () => {
    const parent = track();
    const candidate = { id: "video", provider: "youtube", url: parent.sourceUrl, title: parent.title,
      formats: [], permission: "unknown", confidence: "review", score: 0, reasons: [], official: false,
      chapters: ["First", "Current", "Current"].map((title, index) => ({
        title, id: String(index), startTime: index * 30, endTime: index * 30 + 30, confidence: "review" as const,
      })) };
    const scroll = vi.fn();
    const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollIntoView");
    Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: scroll });
    try {
      instance = mount(SetTracks, { target: document.body, props: { track: parent,
        origin: { parent, candidate, sourceLabel: "YouTube", sourceUrl: "", album: null, start: 60, chapterId: "old" } } });
      await tick(); await tick();
      const current = document.querySelector(".set-entry[aria-current]");
      expect(current?.textContent).toContain("Current");
      expect(scroll.mock.contexts).toEqual([current]);
    } finally {
      if (original) Object.defineProperty(HTMLElement.prototype, "scrollIntoView", original);
      else Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
    }
  });

  it.each([
    ["SoundCloud", "https://soundcloud.com/fixture/session"],
    ["YouTube", "https://www.youtube.com/watch?v=bad"],
  ])("only offers the %s link when the URL has no video ID", async (label, sourceUrl) => {
    const parent = track({ id: "catalog:1", provider: "spotify" });
    const origin = chapterOrigin(track({ sourceUrl, provenance: {
      chapter: { parentTrackId: parent.id }, parentTrack: parent,
      audioCandidate: { url: "https://www.youtube.com/watch?v=abcdefghijk" },
    } }));
    const onSource = vi.fn();
    instance = mount(SetTracks, { target: document.body, props: { track: parent, onSource,
      origin } });
    await tick();
    expect(document.body.textContent).toContain("Songs in this video");
    expect(document.body.textContent).not.toContain("Play whole video");
    const button = [...document.querySelectorAll("button")].find(node => node.textContent?.includes("Open on " + label));
    button!.click();
    expect(onSource).toHaveBeenCalledWith(parent, sourceUrl);
  });

  it("shows an inline count badge, lists deduplicated entries, and plays the set from the clicked time", async () => {
    const play = vi.fn();
    const entries = mergeSetEntries([], [observation("Song", "Artist", 300), observation("Song", "Artist", 900), observation("Other", "Band", 60)]);
    const t = render({ entries: () => entries, request: vi.fn(), play });
    await tick();
    const badge = document.body.querySelector<HTMLButtonElement>(".set-tracks-badge")!;
    expect(badge.textContent).toContain("2");
    expect(document.body.querySelector(".set-entry")).toBeNull();
    badge.click(); await tick();
    const rows = [...document.body.querySelectorAll<HTMLElement>(".set-entry")];
    expect(rows.map(row => row.querySelector("time")!.textContent)).toEqual(["1:00", "5:00"]);
    rows[1]!.querySelector<HTMLButtonElement>(".set-entry-play")!.click(); await tick();
    expect(play).toHaveBeenCalledWith(t, entries[1]);
  });
  it("opens the canonical track menu for a detected song from its more button", async () => {
    const entries = mergeSetEntries([], [observation("Song", "Artist", 300)]);
    render({ entries: () => entries, request: vi.fn(), play: vi.fn() });
    await tick();
    document.body.querySelector<HTMLButtonElement>(".set-tracks-badge")!.click(); await tick();
    document.body.querySelector<HTMLButtonElement>(".set-entry-more")!.click(); await tick();
    expect(document.body.querySelector('[aria-label="Actions for Song"]')).not.toBeNull();
  });
});
