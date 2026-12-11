// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let handlers: Record<string, (args?: Record<string, unknown>) => unknown> = {};
let caps: Record<string, unknown> = { tauri: true };
vi.mock("./lib/api", () => ({
  capabilities: () => caps,
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(args);
  },
}));
import ShareIndicator from "./ShareIndicator.svelte";
import ShareQrView from "./ShareQrView.svelte";
import { indicatorLabel, indicatorState, remaining } from "./lib/network-share";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; caps = { tauri: true }; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(component: unknown, props: Record<string, unknown> = {}) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(component, { target, props });
  destroy = () => unmount(instance);
  return target;
}
const running = { running: true, connected: 2, port: 8787, url: "https://192.168.1.5:8787", fingerprint: "SHA256:AB:CD", clients: [
  { id: "1", name: "Phone", tier: "control", guest: false, lastUsedAt: 1, connected: true },
  { id: "2", name: "Guest 1", tier: "read", guest: true, lastUsedAt: 1, connected: true },
] };

describe("share status helpers", () => {
  it("has off, sharing and a distinct party state", () => {
    expect(indicatorState(null)).toBe("off");
    expect(indicatorState({ running: false })).toBe("off");
    expect(indicatorState(running)).toBe("sharing");
    expect(indicatorState({ ...running, party: true })).toBe("party");
    expect(indicatorLabel(running)).toBe("Sharing on network · 2 connected");
    expect(indicatorLabel({ ...running, party: true })).toBe("Party mode on · 2 connected");
  });
  it("counts down to expiry", () => {
    expect(remaining(1000, 0)).toBe("16:40");
    expect(remaining(4000, 0)).toBe("1:06:40");
    expect(remaining(10, 10_000)).toBeNull();
  });
});

describe("ShareIndicator", () => {
  it("is hidden while nothing is shared", async () => {
    handlers = { get_network_share: () => ({ running: false }) };
    const target = render(ShareIndicator);
    await settle();
    expect(target.querySelector(".share-indicator")).toBeNull();
  });

  it("shows a quiet indicator with a tooltip, and a panel with the details", async () => {
    handlers = { get_network_share: () => running };
    const target = render(ShareIndicator);
    await settle();
    const button = target.querySelector<HTMLButtonElement>(".share-indicator-button")!;
    expect(button.title).toBe("Sharing on network · 2 connected");
    expect(target.querySelector(".share-indicator")!.getAttribute("data-state")).toBe("sharing");
    button.click();
    await settle();
    expect(target.querySelector("[data-testid=share-address]")!.textContent).toBe("https://192.168.1.5:8787");
    expect(target.querySelector("[data-testid=share-fingerprint]")!.textContent).toBe("SHA256:AB:CD");
    expect(target.querySelectorAll(".share-clients li").length).toBe(2);
    expect(target.textContent).toContain("guest");
  });

  it("uses the party colour state and stops sharing from the panel on the desktop", async () => {
    let state: Record<string, unknown> = { ...running, party: true };
    handlers = {
      get_network_share: () => state,
      set_network_share: () => (state = { running: false }),
    };
    const target = render(ShareIndicator);
    await settle();
    expect(target.querySelector(".share-indicator")!.getAttribute("data-state")).toBe("party");
    target.querySelector<HTMLButtonElement>(".share-indicator-button")!.click();
    await settle();
    [...target.querySelectorAll("button")].find((b) => /Stop sharing/.test(b.textContent ?? ""))!.click();
    await settle();
    expect(calls.some((c) => c.command === "set_network_share" && c.args?.enabled === false)).toBe(true);
    expect(target.querySelector(".share-indicator")).toBeNull();
  });

  it("the web owner view has no Stop button, and guests never poll", async () => {
    caps = { tauri: false, web: true };
    handlers = { get_network_share: () => running };
    const target = render(ShareIndicator);
    await settle();
    target.querySelector<HTMLButtonElement>(".share-indicator-button")!.click();
    await settle();
    expect(target.textContent).not.toContain("Stop sharing");
    expect(target.textContent).toContain("Show QR");
    destroy?.();
    calls.length = 0;
    caps = { tauri: false, web: true, guest: true };
    render(ShareIndicator);
    await settle();
    expect(calls).toEqual([]);
  });

  it("Show QR opens the full-screen view", async () => {
    handlers = {
      get_network_share: () => running,
      create_share_invite: () => ({ role: "guest", code: "ABCDEFGH", display: "ABCD-EFGH", expiresInSeconds: 3600, expiresAt: Math.floor(Date.now() / 1000) + 3600, singleUse: false, url: "https://192.168.1.5:8787", link: "https://192.168.1.5:8787/#pair=ABCDEFGH", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg id=\"qr\"></svg>", appQrSvg: null }),
    };
    const target = render(ShareIndicator);
    await settle();
    target.querySelector<HTMLButtonElement>(".share-indicator-button")!.click();
    await settle();
    [...target.querySelectorAll("button")].find((b) => /Show QR/.test(b.textContent ?? ""))!.click();
    await settle();
    expect(document.querySelector(".share-qr svg#qr")).not.toBeNull();
    expect(document.querySelector("[data-testid=share-code]")!.textContent).toBe("ABCD-EFGH");
    expect(document.querySelector("[data-testid=share-link]")!.textContent).toContain("#pair=ABCDEFGH");
    expect(calls.find((c) => c.command === "create_share_invite")!.args).toEqual({ role: "guest" });
  });
});

describe("ShareQrView expiry", () => {
  it("marks the code expired once the link runs out", async () => {
    handlers = { create_share_invite: () => ({ role: "owner", code: "ABCDEFGH", display: "ABCD-EFGH", expiresInSeconds: 1, expiresAt: Math.floor(Date.now() / 1000) - 5, singleUse: true, url: null, link: "https://h:1/#pair=ABCDEFGH", appLink: "burrata://pair?code=ABCDEFGH", fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: "<svg></svg>" }) };
    const target = render(ShareQrView, { role: "owner", onclose: () => {} });
    await settle();
    expect(target.textContent).toContain("expired");
    expect(target.textContent).toContain("Make a new link");
    expect(target.querySelector(".share-qr-kind")).not.toBeNull();
  });
});
