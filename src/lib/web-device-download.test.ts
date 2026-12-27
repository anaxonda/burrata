// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { HttpTransport } from "./http-transport";
import { webDevice } from "./web-device.svelte";

const LINK = "/v1/stream/a/download?sig=s";
const json = (body: unknown, status = 200) => new Response(typeof body === "string" ? body : JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
let clicked: string[];
let prepare: ReturnType<typeof vi.fn<(url: string, init: RequestInit) => Promise<Response>>>;

function attach(safari = false) {
  const http = new HttpTransport({ fetch: async (input, init) => {
    const url = String(input);
    if (url.endsWith("/v1/stream/sign")) return json({ url: "/s", downloadUrl: LINK, expiresInSeconds: 3600 });
    return prepare(url, init!);
  } });
  webDevice.attach({ deviceId: "d", safari, otherSession: async () => null, disconnect: () => {} } as never, http, false);
}
function homeScreen(value: boolean) { Object.defineProperty(navigator, "standalone", { value, configurable: true }); }
function secure(value: boolean) { Object.defineProperty(window, "isSecureContext", { value, configurable: true }); }

beforeEach(() => {
  clicked = [];
  prepare = vi.fn(async () => json({ ok: true }));
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { clicked.push(this.getAttribute("href")!); });
});
afterEach(() => {
  webDevice.detach();
  Reflect.deleteProperty(navigator, "standalone");
  Reflect.deleteProperty(navigator, "share");
  Reflect.deleteProperty(navigator, "canShare");
  Reflect.deleteProperty(window, "isSecureContext");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("shows the message in every browser while the server prepares, then lets the browser save", async () => {
  attach();
  let ready!: (response: Response) => void;
  prepare.mockImplementation(() => new Promise(resolve => { ready = resolve; }));
  const download = webDevice.downloadTrack("a");
  await vi.waitFor(() => expect(prepare).toHaveBeenCalled());
  expect(prepare.mock.calls[0][0]).toBe(`${LINK}&prepare=1`);
  expect(webDevice.downloadHint).toMatch(/^Preparing the download/);
  expect(clicked).toEqual([]);
  // A long preparation begins its answer with spaces.
  ready(json('   {"ok":true}'));
  await download;
  expect(clicked).toEqual([LINK]);
  expect(webDevice.downloadHint).not.toMatch(/Preparing/);
});

it.each([
  ["an error answer", () => json({ ok: false, error: { code: "SOURCE_FAILED" } }, 502), /could not be prepared/],
  ["a late failure", () => json('  {"ok":false,"error":{"code":"BUSY"}}'), /busy/],
  ["an answer cut off", () => json("  "), /could not be prepared/],
])("%s is told in the page, with another try, and no file appears", async (_name, answer, words) => {
  attach(true);
  prepare.mockImplementation(async () => answer());
  await webDevice.downloadTrack("a");
  expect(clicked).toEqual([]);
  expect(webDevice.downloadHint).toBe("");
  expect(webDevice.downloadFailure).toEqual({ trackId: "a", message: expect.stringMatching(words) });
  prepare.mockImplementation(async () => json({ ok: true }));
  await webDevice.downloadTrack(webDevice.downloadFailure!.trackId);
  expect(webDevice.downloadFailure).toBeNull();
  expect(clicked).toEqual([`${LINK}&format=safari`]);
});

it("another download stops the one being prepared", async () => {
  attach();
  let first!: AbortSignal;
  prepare.mockImplementationOnce((_url, init) => new Promise((_resolve, reject) => {
    first = init.signal!;
    first.addEventListener("abort", () => reject(first.reason));
  }));
  const one = webDevice.downloadTrack("a");
  await vi.waitFor(() => expect(first).toBeDefined());
  await Promise.all([one, webDevice.downloadTrack("b")]);
  expect(first.aborted).toBe(true);
  expect(clicked).toEqual([LINK]);
  expect(webDevice.downloadFailure).toBeNull();
});

it("the home-screen app on plain http says at once that only Safari can save files", async () => {
  attach(true); homeScreen(true); secure(false);
  const open = vi.spyOn(window, "open");
  await webDevice.downloadTrack("a");
  expect(webDevice.downloadHint).toMatch(/Open Burrata in Safari to download/);
  expect(webDevice.downloadReady).toBeNull();
  expect(prepare).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  expect(clicked).toEqual([]);
});

it("the home-screen app on https shares the file under its name", async () => {
  attach(true); homeScreen(true); secure(true);
  const open = vi.spyOn(window, "open");
  const share = vi.fn(async (_data: { files: File[] }) => {});
  Object.assign(navigator, { share, canShare: () => true });
  vi.stubGlobal("fetch", async () => new Response("song", { headers: { "content-type": "audio/mp4", "content-disposition": "attachment; filename=\"a.m4a\"; filename*=UTF-8''Bj%C3%B6rk%20-%20J%C3%B3ga.m4a" } }));
  await webDevice.downloadTrack("a");
  expect(share.mock.calls[0][0].files[0].name).toBe("Björk - Jóga.m4a");
  expect(webDevice.downloadReady).toBeNull();
  // Closing the sheet is no failure; a refusal waits for a tap.
  share.mockRejectedValueOnce(new DOMException("closed", "AbortError"));
  await webDevice.downloadTrack("a");
  expect(webDevice.downloadReady).toBeNull();
  share.mockRejectedValueOnce(new DOMException("no tap", "NotAllowedError"));
  await webDevice.downloadTrack("a");
  expect(webDevice.downloadFailure).toBeNull();
  const ready = webDevice.downloadReady as unknown as { share: () => Promise<boolean> };
  // Refused again: the file is kept for the next tap.
  share.mockRejectedValueOnce(new DOMException("no tap", "NotAllowedError"));
  expect(await ready.share()).toBe(false);
  expect(webDevice.downloadReady).not.toBeNull();
  expect(await ready.share()).toBe(true);
  expect(share).toHaveBeenCalledTimes(5);
  expect(open).not.toHaveBeenCalled();
  expect(clicked).toEqual([]);
});
