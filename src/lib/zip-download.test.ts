// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { HttpTransport, UNREACHABLE_TEXT } from "./http-transport";
import { webDevice } from "./web-device.svelte";

const LINK = "/v1/stream/zip%3Aj/download?sig=s";
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const album = { kind: "album" as const, name: "Album", tracks: [{ id: "a", title: "A", artist: "X", extra: "not sent" }, { id: "b" }, { id: "c" }] };
const running = (done: number) => ({ id: "j", state: "running", done, total: 3, failed: 0 });
const ready = (more = {}) => ({ id: "j", state: "ready", done: 3, total: 3, failed: 0, size: 10, downloadUrl: LINK, ...more });
let clicked: string[];
let calls: { method: string; url: string; init: RequestInit }[];
let answers: (() => Response | Promise<Response>)[];

function attach(safari = false) {
  const http = new HttpTransport({ fetch: async (input, init) => {
    calls.push({ method: init?.method ?? "GET", url: String(input), init: init! });
    if (init?.method === "DELETE") return json({ ok: true });
    return (answers.length > 1 ? answers.shift()! : answers[0])();
  } });
  webDevice.attach({ deviceId: "d", safari, otherSession: async () => null, disconnect: () => {} } as never, http, false);
}
function homeScreen(secure: boolean) {
  Object.defineProperty(navigator, "standalone", { value: true, configurable: true });
  Object.defineProperty(window, "isSecureContext", { value: secure, configurable: true });
}
const deleted = () => calls.filter(call => call.method === "DELETE").map(call => call.url);
const tick = () => vi.advanceTimersByTimeAsync(1000);

beforeEach(() => {
  vi.useFakeTimers();
  clicked = []; calls = [];
  answers = [() => json(running(0), 202)];
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { clicked.push(this.getAttribute("href")!); });
});
afterEach(() => {
  webDevice.detach();
  for (const name of ["standalone", "share", "canShare"]) Reflect.deleteProperty(navigator, name);
  Reflect.deleteProperty(window, "isSecureContext");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("counts the songs and hands the file over only when it is ready", async () => {
  attach(true);
  const work = webDevice.downloadZip(album);
  expect(webDevice.zip.running).toBe(true);
  expect(webDevice.zip.hint).toBe("Preparing the zip file: 0 of 3 songs");
  await vi.advanceTimersByTimeAsync(0);
  expect(JSON.parse(String(calls[0].init.body))).toEqual({ name: "Album", kind: "album", format: "safari", tracks: [{ id: "a", title: "A", artist: "X" }, { id: "b" }, { id: "c" }] });
  answers = [() => json(running(2))];
  await tick();
  expect(webDevice.zip.hint).toBe("Preparing the zip file: 2 of 3 songs");
  expect(clicked).toEqual([]);
  answers = [() => json(ready())];
  await tick();
  await work;
  expect(clicked).toEqual([LINK]);
  expect(webDevice.zip.running).toBe(false);
  expect(webDevice.zip.hint).not.toMatch(/Preparing/);
  expect(deleted()).toEqual([]);
});

it("says how many songs are missing", async () => {
  attach();
  answers = [() => json(ready({ failed: 1 }))];
  await webDevice.downloadZip(album);
  expect(webDevice.zip.hint).toBe("The zip file is ready. 1 of 3 songs could not be added; the list is in the file.");
  expect(clicked).toEqual([LINK]);
});

it("cancelling stops the work on the server and hands nothing over", async () => {
  attach();
  const work = webDevice.downloadZip(album);
  await tick();
  webDevice.zip.clear();
  await work;
  expect(deleted()).toEqual(["/v1/zip/j"]);
  // Cancelled before the server had answered: ended as soon as its answer names the work.
  let started!: (response: Response) => void;
  answers = [() => new Promise(resolve => { started = resolve; })];
  const early = webDevice.downloadZip(album);
  await vi.advanceTimersByTimeAsync(0);
  webDevice.zip.clear();
  started(json(running(0), 202));
  await early;
  expect(deleted()).toEqual(["/v1/zip/j", "/v1/zip/j"]);
  // Leaving the page is the same.
  answers = [() => json(running(0), 202)];
  const left = webDevice.downloadZip(album);
  await vi.advanceTimersByTimeAsync(0);
  window.dispatchEvent(new Event("pagehide"));
  await left;
  expect(deleted()).toHaveLength(3);
  expect(webDevice.zip.shown).toBe(false);
  expect(clicked).toEqual([]);
});

it.each([
  ["a refusal", () => json({ error: { code: "TOO_MANY_SONGS", message: "Select fewer songs." } }, 413), "Select fewer songs."],
  ["every song failing", () => json({ ...running(3), state: "failed", error: { code: "ALL_FAILED", message: "None of the 3 songs could be downloaded." } }), "None of the 3 songs could be downloaded."],
  ["an unknown answer", () => new Response("<html>", { status: 502 }), "The zip file could not be made."],
])("%s is told in the page, with another try, and no file appears", async (_name, answer, words) => {
  attach();
  answers = [answer];
  await webDevice.downloadZip(album);
  expect(clicked).toEqual([]);
  expect(webDevice.zip.hint).toBe("");
  expect(webDevice.zip.failure).toEqual({ request: album, message: words });
  answers = [() => json(ready())];
  await webDevice.downloadZip(webDevice.zip.failure!.request);
  expect(webDevice.zip.failure).toBeNull();
  expect(clicked).toEqual([LINK]);
});

it("waits out a lost connection, but not for ever", async () => {
  attach();
  const work = webDevice.downloadZip(album);
  await vi.advanceTimersByTimeAsync(0);
  answers = [() => { throw new TypeError("Load failed"); }];
  await vi.advanceTimersByTimeAsync(20_000);
  expect(webDevice.zip.running).toBe(true);
  await vi.advanceTimersByTimeAsync(60_000);
  await work;
  expect(webDevice.zip.failure?.message).toBe(UNREACHABLE_TEXT);
});

it("keeps one zip file at a time, and saving a single song beside it", async () => {
  attach();
  const work = webDevice.downloadZip(album);
  await vi.advanceTimersByTimeAsync(0);
  await webDevice.downloadZip({ ...album, name: "Other" });
  expect(webDevice.error).toMatch(/already being prepared/);
  expect(calls.filter(call => call.method === "POST")).toHaveLength(1);
  webDevice.clearDownload();
  expect(webDevice.zip.running).toBe(true);
  webDevice.zip.clear();
  await work;
});

it("the home-screen app on plain http says so before the server starts any work", async () => {
  attach(true); homeScreen(false);
  await webDevice.downloadZip(album);
  expect(webDevice.downloadHint).toMatch(/Open Burrata in Safari to download/);
  expect(webDevice.zip.shown).toBe(false);
  expect(calls).toEqual([]);
  expect(clicked).toEqual([]);
});

it("the home-screen app on https goes through the shared hand-over and never follows the link", async () => {
  attach(true); homeScreen(true);
  const share = vi.fn(async (_data: { files: File[] }): Promise<void> => { throw new DOMException("no tap", "NotAllowedError"); });
  Object.assign(navigator, { share, canShare: () => true });
  vi.stubGlobal("fetch", async () => new Response("zip", { headers: { "content-type": "application/zip", "content-disposition": "attachment; filename=\"Album.zip\"" } }));
  answers = [() => json(ready({ failed: 1 }))];
  await webDevice.downloadZip(album);
  expect(share.mock.calls[0][0].files[0]).toMatchObject({ name: "Album.zip", type: "application/zip" });
  // What is left to do is offered like that of a single download.
  expect(webDevice.downloadReady).toHaveProperty("share");
  expect(webDevice.downloadHint).toBe("The download is ready.");
  expect(webDevice.zip.hint).toMatch(/1 of 3 songs could not be added/);
  expect(clicked).toEqual([]);
});

it("is offered only where it works", () => {
  expect(webDevice.canZip).toBe(false);
  attach();
  expect(webDevice.canZip).toBe(true);
  const permissions = { library: { mode: "all" }, searchOnline: true, saveToDevice: false } as never;
  webDevice.active!.guest = true;
  expect(webDevice.canZip).toBe(false);
  webDevice.me = { kind: "guest", permissions };
  expect(webDevice.canZip).toBe(false);
  webDevice.me = { kind: "guest", permissions: { ...permissions as object, saveToDevice: true } as never };
  expect(webDevice.canZip).toBe(true);
  webDevice.me = { kind: "party", permissions: null };
  expect(webDevice.canZip).toBe(false);
  webDevice.me = null;
  webDevice.active!.guest = false;
  vi.stubGlobal("__TAURI__", { core: {} });
  expect(webDevice.canZip).toBe(false);
});
