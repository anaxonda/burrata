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
import NetworkShareSettings from "./NetworkShareSettings.svelte";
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
    handlers = { get_network_share: () => running, create_share_invite: () => ({ role: "owner", code: "ABCDEFGH", display: "ABCD-EFGH", expiresInSeconds: 1, expiresAt: Math.floor(Date.now() / 1000) - 5, singleUse: true, url: null, link: "https://h:1/#pair=ABCDEFGH", appLink: "burrata://pair?code=ABCDEFGH", fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: "<svg></svg>" }) };
    const target = render(ShareQrView, { role: "owner", onclose: () => {} });
    await settle();
    expect(target.textContent).toContain("expired");
    expect(target.textContent).toContain("Make a new link");
    expect(target.querySelector(".share-qr-kind")).not.toBeNull();
  });
});

describe("ShareIndicator party mode", () => {
  const party = {
    active: true,
    connected: 3,
    settings: { allowPlayNext: false, skipMode: "vote", voteThreshold: null, queueLimit: 3, rateLimitSeconds: 20, explicitFilter: false, autoStart: true },
    link: { code: "ABCDEFGH", display: "ABCD-EFGH", url: "https://h:8787", link: "https://h:8787/#party=ABCDEFGH", qrSvg: "<svg id=\"pq\"></svg>", expiresAt: Math.floor(Date.now() / 1000) + 3600 },
    guests: [{ id: "g1", name: "Ann", connected: true, pending: 2, adds: 2, joinedAt: 1 }],
    queue: [{ entryId: "e1", track: { id: "t", title: "Song", artist: "Band" }, addedBy: "Ann" }],
    skip: { mode: "vote", votes: 1, needed: 3 },
    recentAdds: [] as { seq: number; name: string; title: string; at: number }[],
  };

  it("shows the party state with connected guests, the guest list and End party", async () => {
    let status: Record<string, unknown> = { ...running, party: true, connected: 5 };
    handlers = {
      get_network_share: () => status,
      get_party: () => party,
      party_end: () => { status = { ...running }; return { ended: true }; },
    };
    const target = render(ShareIndicator);
    await settle();
    expect(target.querySelector(".share-indicator")!.getAttribute("data-state")).toBe("party");
    // The count is the party's connected guests, not every paired device.
    expect(target.querySelector(".share-indicator-count")!.textContent).toBe("3");
    target.querySelector<HTMLButtonElement>(".share-indicator-button")!.click();
    await settle();
    expect(target.querySelector("h3")!.textContent).toBe("Party mode on");
    expect(target.querySelector("[data-testid=party-panel]")!.textContent).toContain("Ann");
    expect(target.querySelector("[data-testid=party-host-votes]")!.textContent).toBe("1 of 3 want to skip");
    target.querySelector<HTMLButtonElement>("[data-testid=party-end]")!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_end")).toBe(true);
    expect(target.querySelector(".share-indicator")!.getAttribute("data-state")).toBe("sharing");
  });

  it("toasts the host when a guest adds a track (not for adds from before it looked)", async () => {
    let adds = [{ seq: 1, name: "Old", title: "Earlier", at: 1 }];
    handlers = { get_network_share: () => ({ ...running, party: true }), get_party: () => ({ ...party, recentAdds: adds }) };
    const target = render(ShareIndicator, { intervalMs: 20 });
    await settle();
    expect(document.body.querySelector("[data-testid=party-toasts]")).toBeNull();
    adds = [...adds, { seq: 2, name: "Ann", title: "Song", at: 2 }];
    await new Promise((r) => setTimeout(r, 120));
    await settle();
    expect(document.body.querySelector("[data-testid=party-toasts]")!.textContent).toContain("Ann added Song");
    void target;
  });

  it("starts a party from the sharing panel and sends settings changes as tools", async () => {
    let status: Record<string, unknown> = { ...running };
    handlers = {
      get_network_share: () => status,
      party_start: () => { status = { ...running, party: true }; return party; },
      get_party: () => party,
      set_party_settings: () => party,
    };
    const target = render(ShareIndicator);
    await settle();
    target.querySelector<HTMLButtonElement>(".share-indicator-button")!.click();
    await settle();
    target.querySelector<HTMLButtonElement>("[data-testid=party-start]")!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_start")).toBe(true);
    expect(document.body.querySelector("#share-qr-title")!.textContent).toBe("Join the party");
    expect(document.body.querySelector("[data-testid=share-link]")!.textContent).toContain("#party=");
  });
});

describe("ShareQrView guest access", () => {
  const invitation = { display: "ABCD-EFGH", link: "https://share.example/#pair=ABCDEFGH", expiresAt: Math.floor(Date.now() / 1000) + 3600 };
  const props = { role: "guest", onclose: () => {} };
  it("preserves a near-expiry window and serializes confirmed toggles in both directions", async () => {
    let confirm!: () => void;
    handlers = {
      get_network_share: () => ({ guestOpen: true, guestOpenUntil: Math.floor(Date.now()/1000) + 60 }),
      create_share_invite: (args) => args?.networkWide === false
        ? new Promise(resolve => { confirm = () => resolve({ ...invitation, networkWide: false }); })
        : { ...invitation, networkWide: true },
    };
    const target = render(ShareQrView, props);
    await settle();
    const box = target.querySelector<HTMLInputElement>("input")!;
    expect(box.checked).toBe(true);
    box.click();
    await settle();
    expect(box.checked).toBe(true);
    expect(box.disabled).toBe(true);
    box.click();
    confirm();
    await settle();
    expect(box.checked).toBe(false);
    box.click();
    await settle();
    expect(box.checked).toBe(true);
    expect(calls.filter(c => c.command === "create_share_invite").map(c => c.args)).toEqual([
      { role: "guest" }, { role: "guest", networkWide: false }, { role: "guest", networkWide: true },
    ]);
  });
  it("does not issue on failed initialization or after a delayed read outlives the dialog", async () => {
    handlers = { get_network_share: () => { throw new Error("Unavailable"); } };
    const target = render(ShareQrView, props);
    await settle();
    expect(target.querySelector("[role=alert]")?.textContent).toContain("Unavailable");
    let finish!: () => void;
    handlers.get_network_share = () => new Promise(resolve => { finish = () => resolve({ guestOpen: true }); });
    target.querySelector<HTMLButtonElement>(".share-qr-error + button")!.click();
    await settle();
    destroy?.();
    destroy = undefined;
    finish();
    await settle();
    expect(calls.map(c => c.command)).toEqual(["get_network_share","get_network_share"]);
  });
  it("issues only one link after the guest certificate is ready", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let state = "pending";
      handlers = { get_network_share: () => ({ tls: { state } }), create_share_invite: () => invitation };
      const target = render(ShareQrView, props);
      await settle();
      expect(calls.map(c => c.command)).toEqual(["get_network_share"]);
      state = "needsTrust";
      await vi.advanceTimersByTimeAsync(2000);
      await settle();
      expect(target.textContent).toContain(invitation.link);
      expect(calls.map(c => c.command)).toEqual(["get_network_share","get_network_share","create_share_invite"]);
    } finally { destroy?.(); destroy = undefined; vi.useRealTimers(); }
  });
  it("waits for the active party's browser certificate without starting another party", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let ready = false;
      handlers = { get_party: () => ({ active: true, link: ready ? { ...invitation, link: "https://share.example/#party=ABCDEFGH" } : { pending: true, link: null } }) };
      const target = render(ShareQrView, { ...props, role: "party" });
      await settle();
      expect(target.querySelector("[data-testid=share-link]")).toBeNull();
      ready = true;
      await vi.advanceTimersByTimeAsync(1000);
      await settle();
      expect(target.textContent).toContain("https://share.example/#party=");
      expect(calls.map(c => c.command)).toEqual(["get_party","get_party"]);
    } finally { destroy?.(); destroy = undefined; vi.useRealTimers(); }
  });
});

describe("ShareQrView owner pairing during browser setup", () => {
  const owner = { role: "owner", code: "ABCDEFGH", display: "ABCD-EFGH", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: null, link: null, appLink: "burrata://pair?code=ABCDEFGH", fingerprint: "SHA256:AB", qrSvg: null, appQrSvg: "<svg data-app></svg>" };
  it("shows the native app code at once and the browser link for the same code when ready", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let state = "pending";
      handlers = { get_network_share: () => ({ running: true, url: "https://host.local:8787", tls: { state } }), create_share_invite: () => (state === "ready" ? { ...owner, qrSvg: "<svg data-browser></svg>" } : owner) };
      const target = render(ShareQrView, { role: "owner", onclose: () => {} });
      await settle();
      expect(target.querySelector("[data-app]")).not.toBeNull();
      expect(target.querySelector("[data-browser]")).toBeNull();
      expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe("ABCD-EFGH");
      expect(target.textContent).toContain("burrata://pair?code=ABCDEFGH");
      state = "ready";
      await vi.advanceTimersByTimeAsync(1000);
      await settle();
      target.querySelectorAll<HTMLButtonElement>(".share-qr-kind button")[0].click();
      await settle();
      expect(target.querySelector("[data-testid=share-link]")!.textContent).toBe("https://host.local:8787/#pair=ABCDEFGH");
      expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe("ABCD-EFGH");
      // The browser QR renders once the certificate is ready, not the DNS hint.
      expect(target.querySelector("[data-browser]")).not.toBeNull();
      expect(target.textContent).not.toContain("needs a reachable DNS");
      expect(calls.filter(c => c.command === "create_share_invite")).toHaveLength(2);
    } finally { destroy?.(); destroy = undefined; vi.useRealTimers(); }
  });
});

describe("sharing persistence and roles", () => {
  it("refreshes settings while the browser certificate is pending", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let state: Record<string, unknown> = { ...running, url: null, tls: { state: "pending" } };
      handlers = { get_network_share: () => state };
      const target = render(NetworkShareSettings);
      await settle();
      expect(target.textContent).not.toContain("https://ready.example:8787");
      state = { ...running, url: "https://ready.example:8787", tls: { state: "ready" } };
      await vi.advanceTimersByTimeAsync(2000);
      await settle();
      expect(target.textContent).toContain("https://ready.example:8787");
      const reads = calls.length;
      await vi.advanceTimersByTimeAsync(6000);
      expect(calls.length).toBe(reads);
    } finally { destroy?.(); destroy = undefined; vi.useRealTimers(); }
  });
  it("lets settings retry a failed Stop without enabling the host", async () => {
    let state: Record<string, unknown> = { ...running, enabled: true, acknowledged: true };
    handlers = {
      get_network_share: () => state,
      set_network_share: () => {
        if (state.running) {
          state = { running: false, enabled: true, offSavePending: true, error: "Could not save Off" };
          throw new Error("Could not save Off");
        }
        return (state = { running: false, enabled: false });
      },
    };
    const target = render(NetworkShareSettings);
    await settle();
    const toggle = target.querySelector<HTMLInputElement>("#network-share-toggle")!;
    toggle.click();
    await settle();
    expect(toggle.disabled).toBe(true);
    expect(target.textContent).not.toContain("Could not start");
    Array.from(target.querySelectorAll("button")).find(b => b.textContent === "Retry saving Off")!.click();
    await settle();
    expect(toggle.checked).toBe(false);
    expect(toggle.disabled).toBe(false);
    expect(calls.filter(c => c.command === "set_network_share").map(c => c.args?.enabled)).toEqual([false, false]);
  });
  it("retains the retry action while stopped and sends only Off", async () => {
    handlers = {
      get_network_share: () => ({ running: false, enabled: true, offSavePending: true }),
      set_network_share: () => ({ running: false, enabled: false }),
    };
    const target = render(ShareIndicator);
    await settle();
    const retry = target.querySelector("button")!;
    expect(retry.textContent).toContain("Retry saving Off");
    retry.click();
    await settle();
    expect(calls[calls.length - 1]?.args).toEqual({ enabled: false });
    expect(target.querySelector("button")).toBeNull();
  });
  it("labels native and expiring browser owners by tier and only the guest as guest", async () => {
    handlers = { get_network_share: () => ({ ...running, clients: [
      ...running.clients, { ...running.clients[0], name: "Browser", id: "3", expiresAt: 1234, tier: "manage" },
    ] }) };
    const target = render(ShareIndicator);
    await settle();
    target.querySelector<HTMLButtonElement>(".share-indicator-button")!.click();
    await settle();
    expect(Array.from(target.querySelectorAll("li small"), el => el.textContent)).toEqual(["control","guest","manage"]);
  });
});
