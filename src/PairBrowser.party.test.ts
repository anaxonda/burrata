// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const pair = vi.fn(async () => ({ role: "guest", party: true, displayName: "Ann", name: "guest-party-1", tier: "read", remoteManage: false }));
let party = true;
vi.mock("./lib/http-transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/http-transport")>()),
  HttpTransport: class {},
  fetchStatus: async () => ({ ui: true, guestOpen: false, secure: true, party }),
  pairBrowser: (...args: unknown[]) => (pair as (...a: unknown[]) => unknown)(...args),
  logoutBrowser: async () => {},
}));
import PairBrowser from "./PairBrowser.svelte";

const memory = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: {
    getItem: (key: string) => memory.get(key) ?? null,
    setItem: (key: string, value: string) => void memory.set(key, String(value)),
    removeItem: (key: string) => void memory.delete(key),
    clear: () => memory.clear(),
  },
});

let destroy: (() => void) | undefined;
afterEach(() => { vi.unstubAllGlobals(); destroy?.(); destroy = undefined; document.body.innerHTML = ""; localStorage.clear(); pair.mockClear(); location.hash = ""; party = true; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(onPaired = vi.fn(), existingSession: import("./lib/http-transport").WebSession | null = null) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(PairBrowser, { target, props: { onPaired, existingSession } });
  destroy = () => unmount(instance);
  return { target, onPaired };
}

describe("joining a party link", () => {
  it("asks for a name first, then joins with it and a browser id, and keeps the name", async () => {
    location.hash = "#party=ABCD1234";
    const { target, onPaired } = render();
    await settle();
    expect(target.querySelector("[data-testid=party-join]")).not.toBeNull();
    expect(pair).not.toHaveBeenCalled();
    const input = target.querySelector<HTMLInputElement>("[data-testid=party-name]")!;
    input.value = "Ann";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const [body] = pair.mock.calls[0] as unknown as [{ code: string; name: string; client: string }];
    expect(body.code).toBe("ABCD1234");
    expect(body.name).toBe("Ann");
    expect(body.client).toMatch(/^[0-9a-f]{24}$/);
    expect(localStorage.getItem("burrata.party.name")).toBe("Ann");
    expect(onPaired).toHaveBeenCalled();
  });

  it.each(["paired", "network", "503", "invalid JSON", "null"])("protects saved sessions at party startup (%s)", async (scenario) => {
    vi.resetModules();
    vi.doMock("svelte", () => ({ mount }));
    vi.doMock("./PairBrowser.svelte", () => ({ default: PairBrowser }));
    vi.stubGlobal("fetch", vi.fn(async () => {
      if (scenario === "network") throw new Error("offline");
      if (scenario === "503") return new Response("", { status: 503 });
      if (scenario === "invalid JSON") return new Response("{");
      return Response.json(scenario === "null" ? null : { role: "owner", name: "Browser", tier: "control", remoteManage: false });
    }));
    location.hash = "#party=ABCD1234";
    localStorage.setItem("burrata.party.name", "Dana");
    document.body.innerHTML = '<div id="app"></div>';
    const installWebPlayer = vi.fn();
    const playerLoaded = vi.fn();
    vi.doMock("./lib/web-player", () => { playerLoaded(); return { installWebPlayer }; });
    vi.doMock("./lib/web-device.svelte", () => ({ webDevice: {} }));
    vi.doMock("./lib/remote-server", () => ({ startRemoteDesktop: vi.fn() }));
    vi.doMock("./lib/api", () => ({ capabilities: () => ({ tauri: false }) }));
    vi.doMock("./lib/transport", () => ({ setTransport: vi.fn() }));
    await import("./main");
    await vi.waitFor(() => expect(document.querySelector("[data-testid=party-join], [role=alert]")).not.toBeNull());
    await settle();
    expect(installWebPlayer).not.toHaveBeenCalled();
    // The pairing and party pages do not download the player at all.
    expect(playerLoaded).not.toHaveBeenCalled();
    expect(pair).not.toHaveBeenCalled();
    expect(document.body.textContent).toContain(scenario === "paired" ? "Keep current session" : "Retry");
  });

  it.each(["owner", "guest"] as const)("lets a paired %s decline even with a saved name", async (role) => {
    localStorage.setItem("burrata.party.name", "Dana");
    location.hash = "#party=ABCD1234";
    const session = { role, name: "Browser", tier: "read", remoteManage: false };
    const { target, onPaired } = render(vi.fn(), session);
    await settle();
    expect(target.textContent).toContain("Join the party");
    target.querySelector<HTMLButtonElement>('button[type="button"]')!.click();
    expect(pair).not.toHaveBeenCalled();
    expect(location.hash).toBe("");
    expect(onPaired).toHaveBeenCalledWith(session);
  });

  it("joins at once when this browser already has a name", async () => {
    localStorage.setItem("burrata.party.name", "Dana");
    location.hash = "#party=ABCD1234";
    render();
    await settle();
    expect((pair.mock.calls[0] as unknown as [{ name: string }])[0].name).toBe("Dana");
  });

  it("says the party has ended when a returning guest finds none", async () => {
    localStorage.setItem("burrata.party.joined", "1");
    party = false;
    const { target } = render();
    await settle();
    expect(target.querySelector("[data-testid=party-notice]")!.textContent).toContain("The party has ended");
  });
});

describe("pairing a browser with the numeric code", () => {
  function type(target: HTMLElement, value: string) {
    const input = target.querySelector<HTMLInputElement>("[data-testid=pair-code]")!;
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }

  it("takes numbers only and pairs on the last digit, with nothing to press", async () => {
    const { target, onPaired } = render();
    await settle();
    expect(target.querySelector("form")).toBeNull();
    expect([...target.querySelectorAll("button")].some((b) => /^pair$/i.test(b.textContent ?? ""))).toBe(false);
    type(target, "1234 567");
    await settle();
    expect(pair).not.toHaveBeenCalled();
    // Letters and spaces are dropped as they are typed.
    type(target, "12a34 5678");
    await settle();
    expect(pair).toHaveBeenCalledTimes(1);
    expect((pair.mock.calls[0] as unknown as [{ code: string }])[0].code).toBe("12345678");
    expect(onPaired).toHaveBeenCalled();
    expect(target.querySelector<HTMLInputElement>("[data-testid=pair-code]")!.inputMode).toBe("numeric");
  });

  it("clears a wrong number so it can be typed again", async () => {
    pair.mockRejectedValueOnce(new Error("that code is wrong or has expired"));
    const { target } = render();
    await settle();
    type(target, "11112222");
    await settle();
    expect(target.querySelector("[role=alert]")!.textContent).toContain("wrong");
    expect(target.querySelector<HTMLInputElement>("[data-testid=pair-code]")!.value).toBe("");
    type(target, "33334444");
    await settle();
    expect(pair).toHaveBeenCalledTimes(2);
  });

  it("pairs at once from a scanned link (code and pinned fingerprint in the address)", async () => {
    location.hash = "#pair=12345678&fp=SHA256:AA:BB";
    const { onPaired } = render();
    await settle();
    expect((pair.mock.calls[0] as unknown as [{ code: string }])[0].code).toBe("12345678");
    expect(onPaired).toHaveBeenCalled();
  });
});
