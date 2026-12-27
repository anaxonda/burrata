// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import page from "../../crates/burrata-daemon/src/save_window/index.html?raw";
import script from "../../crates/burrata-daemon/src/save_window/window.js?raw";
import { HttpTransport } from "./http-transport";
import { webDevice } from "./web-device.svelte";

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
let events: string[];
let posts: { url: string; body: Record<string, unknown> }[];
let opened: URL[];
let allow: boolean;

function attach(port: number | null = 8789) {
  const http = new HttpTransport({ fetch: async (input, init) => {
    events.push(`fetch ${input}`);
    if (init?.body) posts.push({ url: String(input), body: JSON.parse(String(init.body)) });
    return json({ ok: true }, 202);
  } });
  http.saveWindowPort = port;
  webDevice.attach({ deviceId: "d", safari: true, otherSession: async () => null, disconnect: () => {} } as never, http, false);
  events = []; posts = [];
}
const about = () => new URLSearchParams(opened[opened.length - 1].hash.slice(1));

beforeEach(() => {
  events = []; posts = []; opened = []; allow = true;
  Object.defineProperty(navigator, "standalone", { value: true, configurable: true });
  Object.defineProperty(window, "isSecureContext", { value: false, configurable: true });
  vi.spyOn(window, "open").mockImplementation((url, target) => {
    events.push(`open ${target}`);
    if (!allow) return null;
    opened.push(new URL(String(url)));
    return {} as Window;
  });
});
afterEach(() => {
  webDevice.detach();
  Reflect.deleteProperty(navigator, "standalone");
  Reflect.deleteProperty(window, "isSecureContext");
  vi.restoreAllMocks();
});

describe("a home-screen app over http", () => {
  it("opens the window in the tap itself, before anything is asked, and then says what it is for", async () => {
    attach();
    const work = webDevice.downloadTrack("youtube:x", "Tom & <b>Jerry</b>");
    // Nothing awaited yet.
    expect(events[0]).toBe("open _blank");
    expect(opened[0].origin).toBe(`http://${location.hostname}:8789`);
    expect(opened[0].pathname + opened[0].search).toBe("/");
    expect(about().get("name")).toBe("Tom & <b>Jerry</b>");
    expect(about().get("kind")).toBe("song");
    const ticket = about().get("ticket")!;
    expect(ticket).toMatch(/^[0-9a-f]{32}$/);
    await work;
    expect(posts).toEqual([{ url: "/v1/save-window", body: { ticket, trackId: "youtube:x", format: "safari" } }]);
    expect(webDevice.downloadHint).toBe("");
    await webDevice.downloadTrack("youtube:x");
    expect(about().get("ticket")).not.toBe(ticket);
  });

  it("does the same for a zip file, also when the songs still have to be loaded", async () => {
    attach();
    let loaded!: (tracks: { id: string }[]) => void;
    const work = webDevice.downloadZipOf({ kind: "album", name: "Album" }, () => { events.push("load"); return new Promise(done => { loaded = done; }); });
    expect(events).toEqual(["open _blank", "load"]);
    expect(about().get("kind")).toBe("zip");
    loaded([{ id: "a" }, { id: "b" }]);
    expect(await work).toBe(true);
    expect(posts[0].body).toEqual({ ticket: about().get("ticket"), zip: { name: "Album", kind: "album", format: "safari", tracks: [{ id: "a" }, { id: "b" }] } });
    expect(webDevice.zip.shown).toBe(false);
    await webDevice.downloadZip({ kind: "tracks", name: "Two", tracks: [{ id: "a" }, { id: "b" }] });
    expect(posts).toHaveLength(2);
  });

  it("tells the window when the songs cannot be loaded or there are none", async () => {
    attach();
    await expect(webDevice.downloadZipOf({ kind: "album", name: "A" }, async () => { throw new Error("gone"); })).rejects.toThrow("gone");
    expect(posts[0].body).toEqual({ ticket: about().get("ticket") });
    expect(await webDevice.downloadZipOf({ kind: "album", name: "A" }, async () => [])).toBe(false);
    expect(posts[1].body).toEqual({ ticket: about().get("ticket") });
  });

  it("asks for a new tap when iOS refuses the window, and asks the server for nothing", async () => {
    attach();
    allow = false;
    await webDevice.downloadTrack("a", "A");
    expect(posts).toEqual([]);
    expect(webDevice.downloadHint).toBe("Tap Save to start the download.");
    const ready = webDevice.downloadReady!;
    allow = true;
    const tapped = ready.share();
    expect(opened).toHaveLength(1);
    await tapped;
    await vi.waitFor(() => expect(posts).toHaveLength(1));
    expect(webDevice.downloadReady).toBeNull();
    expect(webDevice.downloadHint).toBe("");
  });

  it("keeps the sentence about Safari when the server has no such port", async () => {
    attach(null);
    await webDevice.downloadTrack("a");
    expect(opened).toEqual([]);
    expect(events).toEqual([]);
    expect(webDevice.downloadHint).toMatch(/Open Burrata in Safari/);
  });

  it("learns the port again when the session is asked", async () => {
    const http = new HttpTransport({ fetch: async () => json({ role: "guest", saveWindowPort: 9001 }) });
    await http.probeSession();
    expect(http.saveWindowPort).toBe(9001);
  });
});

it("other browsers never open it", async () => {
  Reflect.deleteProperty(navigator, "standalone");
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
  attach();
  await webDevice.downloadTrack("a");
  expect(opened).toEqual([]);
});

/** The page in the window: the files the server sends, run as they are. */
describe("the save window", () => {
  const LINK = "/v1/stream/a/download?sig=s";
  const ticket = "0123456789abcdef0123456789abcdef";
  let asked: string[];
  let clicked: string[];
  let answers: Record<string, (() => Response | Promise<Response>)[]>;
  const text = (id: string) => document.getElementById(id)!.textContent;

  function load(kind: string, name: string, own = ticket) {
    document.body.innerHTML = page.replace(/^[\s\S]*<body>|<\/body>[\s\S]*$/g, "");
    location.hash = String(new URLSearchParams({ ticket: own, kind, name }));
    vi.stubGlobal("fetch", async (url: string) => {
      asked.push(url);
      const queue = answers[url.includes("prepare=1") ? "prepare" : "ticket"];
      return (queue.length > 1 ? queue.shift()! : queue[0])();
    });
    new Function(script)();
  }
  beforeEach(() => {
    vi.useFakeTimers();
    asked = []; clicked = [];
    answers = { ticket: [() => json({ state: "waiting" })], prepare: [() => json({ ok: true })] };
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { clicked.push(this.getAttribute("href")!); });
  });
  afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); location.hash = ""; document.body.className = ""; });

  it("waits for a late answer, prepares the song and only then starts the file", async () => {
    let prepared!: (response: Response) => void;
    answers.prepare = [() => new Promise(done => { prepared = done; }), () => json({ ok: true })];
    load("song", "<img src=x onerror=alert(1)>");
    expect(text("title")).toBe("Preparing your song…");
    expect(text("name")).toBe("<img src=x onerror=alert(1)>");
    expect(document.querySelector("#name img")).toBeNull();
    await vi.advanceTimersByTimeAsync(5000);
    answers.ticket = [() => json({ state: "ready", downloadUrl: LINK })];
    await vi.advanceTimersByTimeAsync(20_000);
    expect(clicked).toEqual([]);
    expect(text("title")).toBe("Preparing your song…");
    prepared(json({ ok: true }));
    await vi.advanceTimersByTimeAsync(1000);
    expect(clicked).toEqual([LINK]);
    expect(text("help")).toBe("Tap More, then Save to Files. X at the top goes back to Burrata.");
    const again = document.getElementById("save")!;
    expect(again.hidden).toBe(false);
    // Again asks first: the file may be gone by now.
    again.dispatchEvent(new MouseEvent("click", { cancelable: true }));
    await vi.advanceTimersByTimeAsync(0);
    expect(clicked).toEqual([LINK, LINK]);
    answers.prepare = [() => json({ error: { code: "ZIP_GONE" } }, 404)];
    again.dispatchEvent(new MouseEvent("click", { cancelable: true }));
    await vi.advanceTimersByTimeAsync(0);
    expect(clicked).toHaveLength(2);
    expect(text("note")).toBe("This zip file is no longer there.");
  });

  it("counts the songs of a zip file and says which are missing", async () => {
    answers.ticket = [() => json({ state: "running", done: 7, total: 12, failed: 1 }), () => json({ state: "ready", done: 12, total: 12, failed: 1, downloadUrl: LINK })];
    load("zip", "Album");
    await vi.advanceTimersByTimeAsync(0);
    expect(text("title")).toBe("Preparing the zip file: 7 of 12 songs");
    await vi.advanceTimersByTimeAsync(2000);
    expect(text("note")).toBe("1 of 12 songs could not be added; the list is in the file.");
    expect(clicked).toEqual([LINK]);
  });

  it.each([
    ["what the server says", () => { answers.ticket = [() => json({ state: "failed", error: { code: "NO_ROOM", message: "No room.", shown: true } })]; }, 0, "No room."],
    ["a song the host does not allow", () => { answers.ticket = [() => json({ state: "ready", downloadUrl: LINK })]; answers.prepare = [() => json({ error: { code: "TOKEN_SCOPE_DENIED", message: "x" } }, 403)]; }, 0, "The host does not allow downloading this song."],
    ["an app that never said", () => {}, 95_000, "Burrata did not say what to save."],
    ["a server out of reach", () => { answers.ticket = [() => Promise.reject(new TypeError("network"))]; }, 90_000, "Burrata cannot be reached."],
    ["a link to somewhere else", () => { answers.ticket = [() => json({ state: "ready", downloadUrl: "https://elsewhere.example/x" })]; }, 0, "Something went wrong on the server."],
  ])("tells %s, and the way back, and starts no file", async (_name, prepare, wait, words) => {
    prepare();
    load("song", "Song");
    await vi.advanceTimersByTimeAsync(wait);
    expect(text("title")).toBe("The song could not be saved");
    expect(text("note")).toBe(words);
    expect(text("help")).toBe("Tap X to go back, then try again.");
    expect(clicked).toEqual([]);
  });

  it("asks nothing without a proper ticket", async () => {
    load("song", "Song", "../web/status");
    await vi.advanceTimersByTimeAsync(0);
    expect(asked).toEqual([]);
    expect(text("title")).toBe("The song could not be saved");
  });
});
