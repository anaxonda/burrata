// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { webDevice } from "./lib/web-device.svelte";

const boot = vi.hoisted(() => ({ mount: vi.fn(), app: vi.fn(), installWebPlayer: vi.fn() }));
vi.mock("svelte", async original => ({ ...await original<typeof import("svelte")>(), mount: boot.mount }));
vi.mock("./App.svelte", () => ({ default: boot.app }));
vi.mock("./lib/web-player", () => ({ installWebPlayer: boot.installWebPlayer }));
vi.mock("./lib/native-dropdown", () => ({ installNativeDropdowns: vi.fn() }));
vi.mock("./lib/page-scroll", () => ({ installPageScroll: vi.fn() }));
vi.mock("./lib/viewport-reset", () => ({ keepDocumentAtTop: vi.fn() }));

beforeEach(() => {
  sessionStorage.clear();
  const listeners = vi.spyOn(window, "addEventListener");
  return () => {
    for (const [name, listener] of listeners.mock.calls) if (name === "vite:preloadError") window.removeEventListener(name, listener);
    listeners.mockRestore();
  };
});

it("starts an installed party tab on App with scoped HTTP and reloads stale chunks only once", async () => {
  document.body.innerHTML = '<link rel="manifest"><div id="app"></div>';
  const reload = vi.fn();
  vi.stubGlobal("location", { hash: "#guest", pathname: "/", search: "", reload });
  const old = Object.getOwnPropertyDescriptor(AbortSignal.prototype, "throwIfAborted");
  Object.defineProperty(AbortSignal.prototype, "throwIfAborted", { configurable: true, value: undefined });
  const any = Object.getOwnPropertyDescriptor(AbortSignal, "any");
  Object.defineProperty(AbortSignal, "any", { configurable: true, value: undefined });
  let speakerAvailable = true, expired = false;
  vi.stubGlobal("fetch", vi.fn(async (url, init) => {
    if (url === "/v1/web/session") return Response.json({ role: "guest", party: true, hostId: "fixture" });
    if (expired) return new Response(null, { status: 401 });
    if (JSON.parse(init.body).name === "get_capabilities") return Response.json({ structuredContent: { result: { tools: [] } } });
    expect(JSON.parse(init.body).name).toBe("get_party_state");
    return Response.json({ structuredContent: { result: { active: true, speakerAvailable, partyName: "Night" } } });
  }));
  try {
    await import("./main");
    await vi.waitFor(() => expect(webDevice.partyView?.partyName).toBe("Night"));
    expect(boot.mount).toHaveBeenCalledWith(boot.app, expect.anything());
    expect(boot.installWebPlayer).not.toHaveBeenCalled();
    expect(document.querySelector("link")?.getAttribute("href")).toBe("/manifest-guest.webmanifest");
    await expect(webDevice.active!.http.callTool("get_capabilities", {}, false, new AbortController().signal)).resolves.toEqual({ tools: [] });
    const mismatch = () => window.dispatchEvent(new Event("vite:preloadError", { cancelable: true }));
    mismatch();
    expect(reload).not.toHaveBeenCalled();
    speakerAvailable = false;
    await webDevice.party!.refresh();
    mismatch();
    mismatch();
    expect(reload).toHaveBeenCalledOnce();
    expired = true;
    const clearHash = vi.spyOn(history, "replaceState");
    await webDevice.party!.refresh();
    expect(clearHash).toHaveBeenCalledWith(null, "", "/");
    expect(reload).toHaveBeenCalledTimes(2);
    expect(webDevice.partyView).toBeNull();
    clearHash.mockRestore();
  } finally {
    webDevice.detach();
    if (any) Object.defineProperty(AbortSignal, "any", any);
    if (old) Object.defineProperty(AbortSignal.prototype, "throwIfAborted", old);
    vi.unstubAllGlobals();
  }
});

it.each(["owner", "guest"])("defers a stale chunk reload while the %s browser is playing", async role => {
  vi.resetModules();
  const { webDevice: device } = await import("./lib/web-device.svelte");
  document.body.innerHTML = '<div id="app"></div>';
  const reload = vi.fn();
  vi.stubGlobal("location", { hash: "", pathname: "/", search: "", reload });
  vi.stubGlobal("fetch", async (url: string) => Response.json(url === "/v1/web/session"
    ? { role, hostId: "fixture" } : { structuredContent: { result: { kind: role } } }));
  let status = "playing";
  let changed!: () => void;
  const off = vi.fn();
  const backend = {
    snapshot: () => ({ status }),
    on: vi.fn((_name, fn) => { changed = fn; return off; }),
    command: vi.fn(), dispose: vi.fn(),
  };
  boot.installWebPlayer.mockResolvedValue({ backend, otherSession: async () => null });
  try {
    await import("./main");
    await vi.waitFor(() => expect(device.active?.guest).toBe(role === "guest"));
    const mismatch = () => window.dispatchEvent(new Event("vite:preloadError", { cancelable: true }));
    mismatch();
    mismatch();
    expect(backend.on).toHaveBeenCalledOnce();
    expect(backend.command).not.toHaveBeenCalled();
    expect(backend.dispose).not.toHaveBeenCalled();
    changed();
    expect(reload).not.toHaveBeenCalled();
    status = "idle";
    changed();
    expect(off).toHaveBeenCalledOnce();
    mismatch();
    expect(reload).toHaveBeenCalledOnce();
  } finally {
    device.detach();
    vi.unstubAllGlobals();
  }
});
