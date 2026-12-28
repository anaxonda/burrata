import { mockAndroidPort } from "./lib/mock-android-port";
// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const h = vi.hoisted(() => ({
  caps: { tauri: true } as Record<string, boolean>,
  calls: [] as [string, unknown][],
  state: {} as Record<string, unknown>,
  lyrics: { status: "notFound" } as Record<string, unknown>,
  nativeFullscreen: false,
  nativeFullscreenGate: null as Promise<void> | null,
}));
const link = { code: "A", display: "A", url: null, link: "https://h/#party=A", qrSvg: "<svg id=\"kq\"></svg>", expiresAt: 0 };
const partyState = () => ({
  active: true, connected: 4, partyName: "Lena's party", settings: {},
  skip: { mode: "vote", votes: 1, needed: 3 },
  nowPlaying: { entryId: "e0", track: { id: "n", title: "Big Song", artist: "Band", artworkUrl: "cover.png", durationSeconds: 200 }, addedBy: "Ann", position: 50, duration: 200, paused: false },
  queue: [{ entryId: "e1", track: { id: "q", title: "Next Song", artist: "Band" }, addedBy: "Maria" }],
  link,
});
vi.mock("./lib/api", () => ({
  capabilities: () => h.caps,
  playable: (url: string) => url,
  call: async (tool: string, args: unknown) => {
    h.calls.push([tool, args]);
    if (tool === "get_current_track_lyrics") return h.lyrics;
    if (tool === "set_now_playing_fullscreen") {
      await h.nativeFullscreenGate;
      const previous = h.nativeFullscreen;
      h.nativeFullscreen = (args as { fullscreen: boolean }).fullscreen;
      return previous;
    }
    return tool === "playback_command" ? {} : h.state;
  },
}));
vi.mock("./lib/transport", () => ({ transport: () => ({ assetUrl: (key: string) => `/asset/${key}`, capabilities: () => h.caps }) }));
import PartyLayer from "./PartyLayer.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; Reflect.deleteProperty(document, "visibilityState"); document.body.innerHTML = ""; h.caps = { tauri: true }; h.calls = []; h.lyrics = { status: "notFound" }; h.nativeFullscreen = false; h.nativeFullscreenGate = null; vi.unstubAllGlobals(); vi.useRealTimers(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); if (!vi.isFakeTimers()) await new Promise((r) => setTimeout(r, 0)); await tick(); }
async function open(state: Record<string, unknown>, size?: [number, number], intervalMs = 60_000, props: Record<string, unknown> = {}) {
  h.state = state;
  if (size) { Object.assign(window, { innerWidth: size[0], innerHeight: size[1] }); }
  const target = document.createElement("div");
  document.body.append(target);
  const onclose = vi.fn();
  const instance = mount(PartyLayer, { target, props: { onclose, intervalMs, ...props } });
  destroy = () => unmount(instance);
  await settle();
  return { target, onclose };
}
const q = (target: HTMLElement, id: string) => target.querySelector(`[data-testid=${id}]`);

describe("PartyLayer", () => {
  it.each([320, 390])("keeps the name off the playing cover at %i", async (width) => {
    const { target } = await open(partyState(), [width, 458]);
    expect(q(target, "kiosk-name")).toBeNull();
    expect(q(target, "party-controls")).not.toBeNull();
  });
  it("draws the party's song itself when no Now Playing is behind the layer", async () => {
    const { target } = await open(partyState(), [1920, 1080], 60_000, { standalone: true });
    const now = q(target, "party-now")!;
    await vi.waitFor(() => expect(target.querySelector(".now-playing-view")).not.toBeNull(), 20_000);
    expect(now.querySelector("h1")!.textContent).toBe("Big Song");
    expect(now.querySelector(".artist-caption")!.textContent).toBe("Band");
    expect(now.querySelector<HTMLImageElement>(".hero-art img")!.src).toContain("cover.png");
    // Artwork and title only: no second player, lyrics or cards.
    expect(now.querySelector("button, audio, .cards")).toBeNull();
    expect(q(target, "kiosk-empty")).toBeNull();
    expect(q(target, "kiosk-join")).toBeTruthy();
    // Over Now Playing the song is already there.
    destroy!(); destroy = undefined; document.body.innerHTML = "";
    expect(q((await open(partyState(), [1920, 1080])).target, "party-now")).toBeNull();
  }, 30_000);

  it("draws a party song that has no artist", async () => {
    const state = partyState();
    delete (state.nowPlaying!.track as { artist?: string }).artist;
    const { target } = await open(state, [1920, 1080], 60_000, { standalone: true });
    await vi.waitFor(() => expect(q(target, "party-now")!.querySelector("h1")?.textContent).toBe("Big Song"), 20_000);
    expect(q(target, "party-now")!.querySelector(".artist-caption")!.textContent).toBe("Artist unknown");
  }, 30_000);

  it("shows the server's cover of a local song in Up next", async () => {
    h.caps = { web: true };
    const { target } = await open({ ...partyState(), queue: [{ entryId: "e1", track: { id: "local:q", title: "Next Song", artist: "Band", provider: "local" }, addedBy: "Maria" }] }, [1920, 1080]);
    expect(q(target, "kiosk-next-list")!.querySelector("img")!.getAttribute("src")).toBe("/asset/track-artwork:local:q");
  });

  it("shows no song area between two songs or before the first one", async () => {
    expect(q((await open({ ...partyState(), nowPlaying: null }, [1920, 1080], 60_000, { standalone: true })).target, "party-now")).toBeNull();
    destroy!(); destroy = undefined; document.body.innerHTML = "";
    const { target } = await open({ ...partyState(), nowPlaying: null, queue: [] }, [1920, 1080], 60_000, { standalone: true });
    expect(q(target, "party-now")).toBeNull();
    expect(q(target, "kiosk-empty")!.textContent).toContain("Add the first song");
  });

  it("says who paused the party while it stays paused", async () => {
    const state = partyState() as { nowPlaying: Record<string, unknown> };
    const { target } = await open({ ...state, nowPlaying: { ...state.nowPlaying, paused: true, pausedBy: "Ann" } }, [1920, 1080]);
    expect(q(target, "kiosk-paused-by")!.textContent).toBe("Paused by Ann");
  });

  it("restores Android system bars when the kiosk closes before entry is acknowledged", async () => {
    h.caps = { web: true };
    vi.stubGlobal("__BURRATA_NATIVE_OUTPUT__", true);
    const channel = { postMessage: vi.fn(), onmessage: null as ((event: MessageEvent<string>) => void) | null };
    vi.stubGlobal("BurrataPartyFullscreen", channel);
    const { target } = await open(partyState());
    const button = q(target, "kiosk-fullscreen") as HTMLButtonElement;
    button.click();
    await settle();
    expect(button.disabled).toBe(true);
    channel.onmessage?.(new MessageEvent("message", { data: "entered" }));
    await settle();
    expect(button.getAttribute("aria-pressed")).toBe("true");
    button.click();
    channel.onmessage?.(new MessageEvent("message", { data: "exited" }));
    await settle();
    expect(button.getAttribute("aria-pressed")).toBe("false");
    button.click();
    destroy!();
    destroy = undefined;
    await settle();
    expect(channel.postMessage.mock.calls).toEqual([["enter"], ["exit"], ["enter"], ["exit"]]);
    expect(h.calls.some(([tool]) => tool === "set_now_playing_fullscreen")).toBe(false);
  });

  it("hides fullscreen in an older Android shell without the channel", async () => {
    h.caps = { web: true };
    vi.stubGlobal("__BURRATA_NATIVE_OUTPUT__", true);
    const { target } = await open(partyState());
    expect(q(target, "kiosk-fullscreen")).toBeNull();
  });

  it("does not offer fullscreen to a remote page inside the Android shell", async () => {
    h.caps = { web: true };
    vi.stubGlobal("BurrataAndroid", mockAndroidPort({ connectRemote: vi.fn() }));
    vi.stubGlobal("BurrataPartyFullscreen", { postMessage: vi.fn() });
    const { target } = await open(partyState());
    expect(q(target, "kiosk-fullscreen")).toBeNull();
  });

  it.each([[412, 915], [915, 412]] as [number, number][])("narrow: all controls stay reachable (in a ... menu), QR toggles independently, Up next is a scrollable list at %i by %i", async (width, height) => {
    const playing = partyState();
    const { target } = await open({ ...playing, queue: Array.from({ length: 6 }, (_, index) => ({
      entryId: `next-${index}`, track: { id: `track-${index}`, title: `Queued track ${index}` },
    })) }, [width, height]);
    expect(q(target, "party-layer")?.getAttribute("data-phone-landscape")).toBe(String(width > height));
    // Up next: a collapsible sheet in portrait ("Up next · 6"), a side list in landscape; either way every entry is reachable.
    if (width < height) {
      expect(q(target, "kiosk-next-toggle")!.textContent).toContain("Up next · 6");
      expect(q(target, "kiosk-next")?.querySelectorAll("li")).toHaveLength(0);
      (q(target, "kiosk-next-toggle") as HTMLButtonElement).click(); await settle();
    }
    expect(q(target, "kiosk-next")?.querySelectorAll("li")).toHaveLength(6);
    // Display / Full screen / Hide QR sit behind the overflow menu on narrow screens.
    (q(target, "party-more") as HTMLButtonElement).click(); await settle();
    // A press outside closes the menu.
    document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })); await settle();
    expect(q(target, "kiosk-qr-toggle-menu")).toBeNull();
    (q(target, "party-more") as HTMLButtonElement).click(); await settle();
    const hide = q(target, "kiosk-qr-toggle-menu") as HTMLButtonElement;
    expect(hide.textContent).toBe("Hide QR");
    expect(q(target, "kiosk-fullscreen-menu")).not.toBeNull();
    expect(target.querySelector("#kq")).toBeNull(); // the QR card is a corner chip until tapped
    (q(target, "kiosk-join-toggle") as HTMLButtonElement).click(); await settle();
    expect(target.querySelector("#kq")).not.toBeNull();
    expect(q(target, "kiosk-guests")!.textContent).toBe("4 guests");
    hide.click(); await settle();
    expect(target.querySelector("#kq")).toBeNull();
  });

  it("hides the control row until activity, reveals it on pointer/focus, and fades it out again", async () => {
    vi.useFakeTimers();
    try {
      const { target } = await open(partyState(), [1280, 800]);
      const controls = q(target, "party-controls")!;
      expect(controls.getAttribute("data-shown")).toBe("false");
      window.dispatchEvent(new Event("pointermove")); await settle();
      expect(controls.getAttribute("data-shown")).toBe("true");
      vi.advanceTimersByTime(3200); await settle();
      expect(controls.getAttribute("data-shown")).toBe("false");
      window.dispatchEvent(new Event("focusin")); await settle();
      expect(controls.getAttribute("data-shown")).toBe("true");
    } finally { vi.useRealTimers(); }
  });

  it("host: clicking an Up next entry jumps playback to it", async () => {
    const onJump = vi.fn();
    h.state = { ...partyState(), queue: [1, 2, 3].map(i => ({ entryId: `e${i}`, track: { id: `q${i}`, title: `Song ${i}` }, addedBy: "Ana" })) };
    Object.assign(window, { innerWidth: 1280, innerHeight: 800 });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(PartyLayer, { target, props: { onclose: vi.fn(), intervalMs: 60_000, onJump } }); destroy = () => unmount(instance); await settle();
    const rows = [...target.querySelectorAll<HTMLButtonElement>("[data-testid=kiosk-next-item]")];
    expect(rows).toHaveLength(3);
    rows[1]!.click();
    expect(onJump).toHaveBeenCalledWith("e2");
  });

  it("without a jump handler (guest) the Up next rows are plain text", async () => {
    const { target } = await open({ ...partyState(), queue: [{ entryId: "e1", track: { id: "q", title: "Song" }, addedBy: null }] }, [1280, 800]);
    expect(q(target, "kiosk-next-item")).toBeNull();
    expect(q(target, "kiosk-next")!.textContent).toContain("Song");
  });

  it.each([[1920, 1080], [570, 900]] as [number, number][])("unmounting leaves nothing of the party layer in the document at %i by %i", async (width, height) => {
    const { target } = await open(partyState(), [width, height]);
    expect(document.querySelector("[data-testid=party-layer]")).not.toBeNull();
    destroy?.(); destroy = undefined;
    // Every fixed child (title, controls, QR card, Up next) lives inside the one root, so removing it removes them all.
    for (const id of ["party-layer", "kiosk-name", "party-controls", "kiosk-join", "kiosk-next", "kiosk-guests"]) expect(document.querySelector(`[data-testid=${id}]`)).toBeNull();
    expect(target.querySelector("#kq")).toBeNull();
  });

  it("keeps the empty kiosk usable when the QR is hidden", async () => {
    const { target } = await open({ ...partyState(), nowPlaying: null, queue: [] }, [1280, 800]);
    (q(target, "kiosk-qr-toggle") as HTMLButtonElement).click();
    await settle();
    expect(target.querySelector("#kq")).toBeNull();
    expect(q(target, "kiosk-empty")?.textContent).toContain("Add the first song");
    expect(target.querySelector('[aria-label="Close party screen"]')).not.toBeNull();
  });

  it("uses native window fullscreen and releases it when the Kiosk closes", async () => {
    const { target } = await open(partyState(), [1280, 800]);
    const fullscreen = q(target, "kiosk-fullscreen") as HTMLButtonElement;
    fullscreen.click();
    await settle();
    expect(h.calls).toContainEqual(["set_now_playing_fullscreen", { fullscreen: true }]);
    expect(fullscreen.getAttribute("aria-pressed")).toBe("true");
    destroy!();
    destroy = undefined;
    await settle();
    expect(h.calls).toContainEqual(["set_now_playing_fullscreen", { fullscreen: false }]);
    expect(h.nativeFullscreen).toBe(false);
  });

  it("restores the native window when Kiosk closes during fullscreen entry", async () => {
    let allowFullscreen!: () => void;
    h.nativeFullscreenGate = new Promise<void>(resolve => { allowFullscreen = resolve; });
    const { target } = await open(partyState(), [1280, 800]);
    const fullscreen = q(target, "kiosk-fullscreen") as HTMLButtonElement;
    fullscreen.click();
    await settle();
    expect(fullscreen.disabled).toBe(true);
    destroy!();
    destroy = undefined;
    allowFullscreen();
    await settle();
    expect(h.calls.filter(([tool]) => tool === "set_now_playing_fullscreen")).toEqual([
      ["set_now_playing_fullscreen", { fullscreen: true }],
      ["set_now_playing_fullscreen", { fullscreen: false }],
    ]);
    expect(h.nativeFullscreen).toBe(false);
  });

  it("keeps a native fullscreen session that was already active", async () => {
    h.nativeFullscreen = true;
    const { target } = await open(partyState(), [1280, 800]);
    (q(target, "kiosk-fullscreen") as HTMLButtonElement).click();
    await settle();
    destroy!();
    destroy = undefined;
    await settle();
    expect(h.calls).not.toContainEqual(["set_now_playing_fullscreen", { fullscreen: false }]);
    expect(h.nativeFullscreen).toBe(true);
  });

  it("follows the screen size: stacked on a portrait tablet and compact on a phone", async () => {
    let view = await open(partyState(), [800, 1280]);
    expect(view.target.querySelector(".pl")!.getAttribute("data-layout")).toBe("stacked");
    expect(q(view.target, "kiosk-next")).not.toBeNull();
    destroy!(); document.body.innerHTML = "";
    view = await open(partyState(), [412, 915]);
    expect(view.target.querySelector(".pl")!.getAttribute("data-layout")).toBe("phone");
    expect(q(view.target, "kiosk-next")).not.toBeNull();
    expect(q(view.target, "kiosk-join")).not.toBeNull();
  });

  it("goes to a big centred QR with 'Add the first song' when nothing is playing or queued", async () => {
    const { target } = await open({ ...partyState(), nowPlaying: null, queue: [] }, [1920, 1080]);
    expect(q(target, "kiosk-empty")!.textContent).toContain("Add the first song");
    expect(q(target, "kiosk-empty")!.textContent).toContain("Scan to add songs");
    expect(q(target, "kiosk-title")).toBeNull();
    expect(target.querySelector("#kq")).not.toBeNull();
  });

  it("pauses hidden polling and coalesces resume behind an in-flight read", async () => {
    vi.useFakeTimers();
    let resolveFirst!: (value: unknown) => void;
    const pending = new Promise(resolve => { resolveFirst = resolve; });
    const { target } = await open(pending as unknown as Record<string, unknown>, [1920, 1080], 20);
    const partyCalls = () => h.calls.filter(([tool]) => tool === "get_party").length;
    expect(partyCalls()).toBe(1);
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(80);
    expect(partyCalls()).toBe(1);
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await settle();
    expect(partyCalls()).toBe(1);
    h.state = { ...partyState(), partyName: "Updated party" };
    resolveFirst(partyState());
    await settle();
    expect(partyCalls()).toBe(2);
    expect(q(target, "kiosk-name")!.textContent).toBe("Updated party");
    await vi.advanceTimersByTimeAsync(50);
    expect(partyCalls()).toBeGreaterThan(2);
  });

  it("closes itself when the party it was showing ends, but still says so when opened with no party", async () => {
    vi.useFakeTimers();
    h.state = partyState();
    const target = document.createElement("div");
    document.body.append(target);
    const onclose = vi.fn();
    const instance = mount(PartyLayer, { target, props: { onclose, intervalMs: 20 } });
    destroy = () => unmount(instance);
    await settle();
    expect(onclose).not.toHaveBeenCalled();
    h.state = { active: false };
    await vi.advanceTimersByTimeAsync(80);
    await settle();
    expect(onclose).toHaveBeenCalled();
    destroy(); destroy = undefined;
    h.state = { active: false };
    const second = await open({ active: false });
    expect(second.target.textContent).toContain("No party is running.");
    expect(second.onclose).not.toHaveBeenCalled();
  });

  it("draws the party layer over Now Playing: name, Up next with who added it, the join QR with the plain link, guests, skip votes", async () => {
    const { target, onclose } = await open(partyState(), [1920, 1080]);
    expect(q(target, "kiosk-name")!.textContent).toBe("Lena's party");
    expect(q(target, "kiosk-next")!.textContent).toContain("Next Song");
    expect(q(target, "kiosk-next")!.textContent).toContain("added by Maria");
    expect(q(target, "kiosk-next")!.querySelector("li.queue-row [data-testid=party-added-by]")).not.toBeNull(); // the shared queue row
    expect(q(target, "kiosk-votes")!.textContent).toBe("1 of 3 want to skip");
    expect(target.textContent).toContain("Scan to add songs");
    expect(q(target, "kiosk-link")!.textContent).toBe("h/#party=A");
    expect(target.querySelector("#kq")).not.toBeNull();
    expect(q(target, "kiosk-guests")!.textContent).toBe("4 guests");
    expect(target.querySelector(".pl")!.getAttribute("data-layout")).toBe("wide");
    // The song, cover and lyrics are Now Playing's own: the layer draws none of them.
    expect(q(target, "kiosk-title")).toBeNull();
    expect(q(target, "kiosk-cover")).toBeNull();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(onclose).toHaveBeenCalled();
  });

  it("offers the Display menu to the host only", async () => {
    const host = vi.fn();
    const mountWith = async (guest: boolean) => {
      h.caps = { tauri: true, guest }; h.state = partyState();
      const target = document.createElement("div"); document.body.append(target);
      const instance = mount(PartyLayer, { target, props: { onclose: vi.fn(), intervalMs: 60_000, onOpenDisplay: host } });
      destroy = () => unmount(instance); await settle(); return target;
    };
    const hostView = await mountWith(false);
    (q(hostView, "party-display") as HTMLButtonElement).click();
    expect(host).toHaveBeenCalledTimes(1);
    destroy!(); document.body.innerHTML = "";
    const guestView = await mountWith(true);
    expect(q(guestView, "party-display")).toBeNull();
  });

  it("offers Party settings to the host only", async () => {
    const open = vi.fn();
    const mountWith = async (guest: boolean) => {
      h.caps = { tauri: true, guest }; h.state = partyState();
      const target = document.createElement("div"); document.body.append(target);
      const instance = mount(PartyLayer, { target, props: { onclose: vi.fn(), intervalMs: 60_000, onOpenSettings: open } });
      destroy = () => unmount(instance); await settle(); return target;
    };
    const hostView = await mountWith(false);
    (q(hostView, "party-settings") as HTMLButtonElement).click();
    expect(open).toHaveBeenCalledTimes(1);
    destroy!(); document.body.innerHTML = "";
    expect(q(await mountWith(true), "party-settings")).toBeNull();
  });

  it("says who paused and draws its own backdrop only when nothing is playing", async () => {
    const state = partyState() as { nowPlaying: Record<string, unknown> };
    state.nowPlaying = { ...state.nowPlaying, paused: true, pausedBy: "Ana" };
    const { target } = await open(state);
    expect(q(target, "kiosk-paused-by")!.textContent).toBe("Paused by Ana");
    expect(target.querySelector(".pl")!.classList.contains("standalone")).toBe(false);
  });
});
