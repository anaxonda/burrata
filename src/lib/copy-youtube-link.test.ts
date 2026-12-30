// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { youtubeLinkCopier } from "./copy-youtube-link";
import type { Track } from "./types";

const song = { id: "one", provider: "local", title: "Song", artist: "Artist" } as Track;
const videoId = "FixtureA_01";
const link = "https://www.youtube.com/watch?v=FixtureA_01";
const notify = vi.fn();
const writeText = vi.fn(async (_text: string) => {});
function browser() {
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  vi.stubGlobal("isSecureContext", true);
}
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); vi.clearAllMocks(); });

it.each(["youtube", "youtube-music"])("writes the %s video ID in the click without a lookup", async provider => {
  browser();
  const resolve = vi.fn();
  const done = youtubeLinkCopier(resolve, notify)({ ...song, provider, providerId: videoId });
  expect(writeText).toHaveBeenCalledWith(link);
  expect(resolve).not.toHaveBeenCalled();
  await done;
  expect(notify).toHaveBeenCalledWith("YouTube link copied");
});

it.each([true, false])("joins clicks and replaces the waiting message, verified=%s", async verified => {
  browser();
  vi.useFakeTimers();
  const resolve = vi.fn(async () => {
    await new Promise(done => setTimeout(done, 500));
    return { videoId, verified };
  });
  const copy = youtubeLinkCopier(resolve, notify);
  const done = copy(song);
  expect(copy({ ...song })).toBe(done);
  await vi.advanceTimersByTimeAsync(500);
  await done;
  expect(resolve).toHaveBeenCalledTimes(1);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(link);
  expect(notify.mock.calls).toEqual([["Looking for this song on YouTube…"], [verified ? "YouTube link copied" : "YouTube link copied. Best match, not verified."]]);
});

it("does not copy a missing match or a lookup error", async () => {
  browser();
  await youtubeLinkCopier(async () => null, notify)(song);
  await youtubeLinkCopier(async () => { throw Error("offline"); }, notify)(song);
  expect(notify.mock.calls).toEqual([["No matching YouTube video found."], ["Couldn’t reach YouTube. Try again."]]);
  expect(writeText).not.toHaveBeenCalled();
});

it("reserves a promised item during activation and retries a refused write on a fresh click", async () => {
  browser();
  const write = vi.fn(async () => { throw Error("activation"); });
  vi.stubGlobal("navigator", { clipboard: { write, writeText } });
  let data!: Promise<Blob>;
  vi.stubGlobal("ClipboardItem", class { constructor(items: Record<string, Promise<Blob>>) { data = items["text/plain"]!; } });
  const resolve = vi.fn(async () => ({ videoId, verified: false }));
  const done = youtubeLinkCopier(resolve, notify)(song);
  expect(write).toHaveBeenCalledTimes(1);
  await done;
  expect((await data).size).toBe(link.length);
  expect(notify).toHaveBeenCalledWith("YouTube link found", expect.any(Function));
  await notify.mock.calls[0]![1]();
  expect(writeText).toHaveBeenCalledWith(link);
  expect(resolve).toHaveBeenCalledTimes(1);
  expect(notify).toHaveBeenLastCalledWith("YouTube link copied. Best match, not verified.");
});

it("copies through a selection on plain HTTP", async () => {
  vi.stubGlobal("isSecureContext", false);
  const exec = vi.fn(() => document.querySelector("textarea")?.value === link);
  Object.defineProperty(document, "execCommand", { configurable: true, value: exec });
  await youtubeLinkCopier(async () => ({ videoId, verified: true }), notify)(song);
  expect(exec).toHaveBeenCalledWith("copy");
  expect(notify).toHaveBeenCalledWith("YouTube link copied");
});

it.each(["HTTP", "promised"])("keeps the last song when an older %s lookup finishes", async mode => {
  vi.useFakeTimers();
  browser();
  const writes: string[] = [];
  const other = { ...song, id: "two", provider: "youtube", providerId: "FixtureB_02" };
  if (mode === "HTTP") {
    vi.stubGlobal("isSecureContext", false);
    Object.defineProperty(document, "execCommand", { configurable: true, value: () => {
      writes.push(document.querySelector("textarea")!.value);
      return true;
    } });
  } else {
    class Item {
      constructor(readonly data: Record<string, Promise<Blob>>) {}
    }
    vi.stubGlobal("ClipboardItem", Item);
    vi.stubGlobal("navigator", { clipboard: {
      write: async ([item]: Item[]) => {
        await item!.data["text/plain"];
        writes.push(link);
      },
      writeText: async (text: string) => { writes.push(text); },
    } });
  }
  const copy = youtubeLinkCopier(async () => {
    await new Promise(done => setTimeout(done, 500));
    return { videoId, verified: true };
  }, notify);
  const first = copy(song);
  await copy(other);
  await vi.advanceTimersByTimeAsync(500);
  await first;
  expect(writes).toEqual(["https://www.youtube.com/watch?v=FixtureB_02"]);
  expect(notify.mock.calls).toEqual([["YouTube link copied"]]);
});

it("ignores a retry saved from a previous song", async () => {
  browser();
  writeText.mockRejectedValueOnce(Error("activation"));
  const copy = youtubeLinkCopier(async () => ({ videoId, verified: true }), notify);
  await copy(song);
  const retry = notify.mock.calls[0]![1];
  await copy({ ...song, id: "two", provider: "youtube", providerId: "FixtureB_02" });
  await retry();
  expect(writeText).toHaveBeenCalledTimes(2);
  expect(writeText).toHaveBeenLastCalledWith("https://www.youtube.com/watch?v=FixtureB_02");
});

it("reuses the first lookup when the user returns to that song", async () => {
  browser();
  vi.useFakeTimers();
  const resolve = vi.fn(async () => {
    await new Promise(done => setTimeout(done, 500));
    return { videoId, verified: true };
  });
  const copy = youtubeLinkCopier(resolve, notify);
  const first = copy(song);
  await copy({ ...song, id: "two", provider: "youtube", providerId: "FixtureB_02" });
  const last = copy(song);
  await vi.advanceTimersByTimeAsync(500);
  await Promise.all([first, last]);
  expect(resolve).toHaveBeenCalledTimes(1);
  expect(writeText.mock.calls).toEqual([["https://www.youtube.com/watch?v=FixtureB_02"], [link]]);
  expect(notify.mock.calls).toEqual([["YouTube link copied"], ["Looking for this song on YouTube…"], ["YouTube link copied"]]);
});
