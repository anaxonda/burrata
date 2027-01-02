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
import NetworkShareSettings from "./DevicesAndSharing.svelte";
import { answerConfirm } from "./lib/confirm.svelte";
import ShareIndicator from "./ShareIndicator.svelte";
import ShareQrView from "./ShareQrView.svelte";
import { indicatorLabel, indicatorState, plainHttpLine, remaining, shortFingerprint } from "./lib/network-share";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; Reflect.deleteProperty(document, "visibilityState"); document.body.innerHTML = ""; calls.length = 0; caps = { tauri: true }; vi.useRealTimers(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); if (!vi.isFakeTimers()) await new Promise((r) => setTimeout(r, 0)); await tick(); }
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
  it("shortens a fingerprint and explains a missing plain-HTTP link", () => {
    expect(shortFingerprint("SHA256:AB:CD:EF:01:23:45:67:89")).toBe("AB:CD:EF:01:23:45…");
    expect(shortFingerprint("SHA256:AB:CD")).toBe("AB:CD");
    expect(plainHttpLine(running)).toBeNull();
    expect(plainHttpLine({ ...running, plainHttp: { enabled: false, error: "cannot open the guest link listener: in use" } })).toContain("Guest links use HTTPS");
    expect(plainHttpLine({ ...running, plainHttp: { enabled: false, reason: "no local network address was found" } })).toBe("No local network address was found.");
    expect(plainHttpLine({ ...running, plainHttpEnabled: false, plainHttp: { enabled: false, error: "x" } })).toBeNull();
  });
  it("counts down to expiry", () => {
    expect(remaining(1000, 0)).toBe("16:40");
    expect(remaining(4000, 0)).toBe("1:06:40");
    expect(remaining(10, 10_000)).toBeNull();
  });
});

describe("ShareIndicator", () => {
  it("is hidden while Devices and Sharing is already open", async () => {
    handlers = { get_network_share: () => running };
    const target = render(ShareIndicator, { here: true });
    await settle();
    expect(target.querySelector(".share-indicator-button")).toBeNull();
  });

  it("is neutral while nothing is shared and still opens Devices and Sharing", async () => {
    handlers = { get_network_share: () => ({ running: false }) };
    const onOpen = vi.fn();
    const target = render(ShareIndicator, { onOpen });
    await settle();
    const button = target.querySelector<HTMLButtonElement>(".share-indicator-button")!;
    expect(button.getAttribute("data-state")).toBe("off");
    button.click();
    expect(onOpen).toHaveBeenCalled();
  });

  it("is a small display-only icon that opens Settings, with no panel, pairing or controls", async () => {
    handlers = { get_network_share: () => running };
    const onOpen = vi.fn();
    const target = render(ShareIndicator, { onOpen });
    await settle();
    const button = target.querySelector<HTMLButtonElement>(".share-indicator-button")!;
    expect(button.title).toBe("Sharing on network · 2 connected");
    expect(button.getAttribute("data-state")).toBe("sharing");
    button.click();
    await settle();
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(target.querySelector("[role=dialog], .share-panel")).toBeNull();
    expect([...target.querySelectorAll("button")]).toHaveLength(1);
  });

  it("uses a distinct party state and shows the party's guest count", async () => {
    handlers = { get_network_share: () => ({ ...running, party: true, connected: 5 }), get_party: () => ({ active: true, connected: 3, recentAdds: [] }) };
    const target = render(ShareIndicator);
    await settle();
    expect(target.querySelector(".share-indicator-button")!.getAttribute("data-state")).toBe("party");
    expect(target.querySelector(".share-indicator-count")!.textContent).toBe("3");
  });

  it("keeps Party visible with zero guests even while sharing settings are already open", async () => {
    caps = { tauri: false, web: true };
    handlers = { get_network_share: () => ({ ...running, party: true, connected: 5 }), get_party: () => ({ active: true, connected: 0, recentAdds: [] }) };
    const onOpen = vi.fn();
    const target = render(ShareIndicator, { here: true, onOpen });
    await settle();
    const button = target.querySelector<HTMLButtonElement>('.share-indicator-button[data-state="party"]')!;
    expect(button.getAttribute("aria-label")).toBe("Party mode on · 0 connected");
    expect(button.querySelector(".share-indicator-count")?.textContent).toBe("0");
    button.click();
    expect(onOpen).toHaveBeenCalledOnce();
  });

  it("the web owner view shows the same icon, and guests never poll", async () => {
    caps = { tauri: false, web: true };
    handlers = { get_network_share: () => running };
    const target = render(ShareIndicator);
    await settle();
    expect(target.querySelector(".share-indicator-button")).not.toBeNull();
    destroy?.();
    calls.length = 0;
    caps = { tauri: false, web: true, guest: true };
    render(ShareIndicator);
    await settle();
    expect(calls).toEqual([]);
  });
});
describe("ShareQrView expiry", () => {
  it("marks the code expired once the link runs out", async () => {
    handlers = { get_network_share: () => running, create_share_invite: () => ({ role: "owner", code: "ABCDEFGH", display: "ABCD-EFGH", expiresInSeconds: 1, expiresAt: Math.floor(Date.now() / 1000) - 5, singleUse: true, url: null, link: "https://h:1/#pair=ABCDEFGH", appLink: "burrata://pair?code=ABCDEFGH", fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: "<svg></svg>" }) };
    const target = render(ShareQrView, { role: "owner", onclose: () => {} });
    await settle();
    expect(target.textContent).toContain("expired");
    expect(target.textContent).toContain("Make a new code");
    // One QR and one number: nothing to choose.
    expect(target.querySelector(".share-qr-kind")).toBeNull();
    expect(target.querySelectorAll("svg").length).toBe(1);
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

  it("toasts the host when a guest adds a track (not for adds from before it looked)", async () => {
    vi.useFakeTimers();
    let adds = [{ seq: 1, name: "Old", title: "Earlier", at: 1 }];
    handlers = { get_network_share: () => ({ ...running, party: true }), get_party: () => ({ ...party, recentAdds: adds }) };
    const target = render(ShareIndicator, { intervalMs: 20 });
    await settle();
    expect(document.body.querySelector("[data-testid=party-toasts]")).toBeNull();
    adds = [...adds, { seq: 2, name: "Ann", title: "Song", at: 2 }];
    await vi.advanceTimersByTimeAsync(120);
    await settle();
    expect(document.body.querySelector("[data-testid=party-toasts]")!.textContent).toContain("Ann added Song");
    void target;
  });

  it("pauses hidden polling and coalesces resume without missing guest additions", async () => {
    vi.useFakeTimers();
    let adds = [{ seq: 1, name: "Old", title: "Earlier", at: 1 }];
    let resolveFirst!: (value: unknown) => void;
    let partyReads = 0;
    handlers = {
      get_network_share: () => ({ ...running, party: true }),
      get_party: () => {
        partyReads++;
        return partyReads === 1
          ? new Promise(resolve => { resolveFirst = resolve; })
          : { ...party, recentAdds: adds };
      },
    };
    render(ShareIndicator, { intervalMs: 20 });
    await settle();
    const count = (command: string) => calls.filter(call => call.command === command).length;
    const shareReads = count("get_network_share");
    expect(partyReads).toBe(1);
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
    adds = [...adds, { seq: 2, name: "Ann", title: "Song", at: 2 }];
    await vi.advanceTimersByTimeAsync(80);
    expect(count("get_network_share")).toBe(shareReads);
    expect(partyReads).toBe(1);
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await settle();
    expect(partyReads).toBe(1);
    resolveFirst({ ...party, recentAdds: [{ seq: 1, name: "Old", title: "Earlier", at: 1 }] });
    await settle();
    expect(count("get_network_share")).toBe(shareReads + 1);
    expect(partyReads).toBe(2);
    expect(document.body.querySelector("[data-testid=party-toasts]")?.textContent).toContain("Ann added Song");
    await vi.advanceTimersByTimeAsync(50);
    expect(partyReads).toBeGreaterThan(2);
  });

  it("Settings starts a party with a QR, lists guests and ends it", async () => {
    let status: Record<string, unknown> = { ...running };
    handlers = {
      get_network_share: () => status,
      party_start: () => { status = { ...running, party: true }; return party; },
      get_party: () => (status.party ? party : { active: false }),
      party_end: () => { status = { ...running }; return { ended: true }; },
      set_party_settings: () => party,
    };
    const target = render(NetworkShareSettings);
    await settle();
    target.querySelector<HTMLButtonElement>("[data-testid=party-start]")!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_start")).toBe(true);
    expect(document.body.querySelector("#share-qr-title")!.textContent).toBe("Join the party");
    expect(document.body.querySelector("[data-testid=share-link]")!.textContent).toContain("#party=");
    expect(document.body.querySelector("#share-qr-title [data-testid=party-hat]")).not.toBeNull();
    expect(document.body.querySelector(".share-qr-code [data-testid=party-hat]")).toBeNull();
    target.querySelector<HTMLButtonElement>(".share-qr-close")!.click();
    await settle();
    target.querySelector<HTMLButtonElement>("#guest-permissions")!.click();
    await settle();
    target.querySelector<HTMLButtonElement>("#party-permissions-tab")!.click();
    await settle();
    expect(target.querySelector("[data-testid=party-panel]")!.textContent).toContain("Ann");
    target.querySelector<HTMLButtonElement>("dialog header button")!.click();
    await settle();
    const kiosk = target.querySelector<HTMLButtonElement>("[data-testid=party-kiosk]")!;
    expect(kiosk.getAttribute("aria-label")).toBe("Show party screen");
    // Opening the screen must not change the URL: a new history entry reads as Back on the phone.
    const opened = vi.fn();
    window.addEventListener("burrata:open-kiosk", opened);
    const before = location.hash;
    kiosk.click();
    window.removeEventListener("burrata:open-kiosk", opened);
    expect(opened).toHaveBeenCalledTimes(1);
    expect(location.hash).toBe(before);
    target.querySelector<HTMLButtonElement>("[data-testid=party-end]")!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_end")).toBe(false);
    answerConfirm(true);
    await settle();
    expect(calls.some((c) => c.command === "party_end")).toBe(true);
    expect(target.querySelector("[data-testid=party-start]")).not.toBeNull();
  });
});

describe("ShareQrView pair and party", () => {
  const invitation = { role: "owner", code: "12345678", display: "1234 5678", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://share.example", link: "https://share.example/#pair=12345678&fp=SHA256:AB", appLink: "burrata://pair?code=12345678", fingerprint: "SHA256:AB", qrSvg: "<svg id=\"pairqr\"></svg>", appQrSvg: "<svg id=\"appqr\"></svg>" };
  const props = { role: "owner", onclose: () => {} };
  it("shows one QR and one numeric code, with nothing to choose", async () => {
    handlers = { get_network_share: () => running, create_share_invite: () => invitation };
    const target = render(ShareQrView, props);
    await settle();
    expect(target.querySelectorAll("svg").length).toBe(1);
    expect(target.querySelector("svg#pairqr")).not.toBeNull();
    expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe("1234 5678");
    expect(target.querySelector("#share-qr-title")!.textContent).toBe("Add a device");
    // No browser/app choice, no guest toggle, no link text.
    expect(target.querySelector("input[type=checkbox]")).toBeNull();
    expect(target.querySelector("[aria-pressed]")).toBeNull();
    expect(target.textContent).not.toContain("Burrata app");
    expect(target.textContent).not.toContain("#pair=");
    expect(calls.find((c) => c.command === "create_share_invite")!.args).toEqual({ role: "owner" });
  });
  it("shows the QR and the number together and keeps certificate details for Advanced", async () => {
    handlers = { get_network_share: () => running, create_share_invite: () => ({ ...invitation, fingerprint: "SHA256:AB:CD:EF:01:23:45:67:89" }) };
    const target = render(ShareQrView, props);
    await settle();
    expect(target.querySelector(".share-qr-code svg")).not.toBeNull();
    expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe(invitation.display);
    expect(target.querySelector("[data-testid=share-fingerprint]")).toBeNull();
    expect(target.querySelector("input[type=checkbox]")).toBeNull();
  });
  it("does not issue on failed initialization or after a delayed read outlives the dialog", async () => {
    handlers = { get_network_share: () => { throw new Error("Unavailable"); } };
    const target = render(ShareQrView, props);
    await settle();
    expect(target.querySelector("[role=alert]")?.textContent).toContain("Unavailable");
    let finish!: () => void;
    handlers.get_network_share = () => new Promise(resolve => { finish = () => resolve({ tls: { state: "ready" } }); });
    target.querySelector<HTMLButtonElement>(".share-qr-error + button")!.click();
    await settle();
    destroy?.();
    destroy = undefined;
    finish();
    await settle();
    expect(calls.map(c => c.command)).toEqual(["get_network_share","get_network_share"]);
  });
  // Integration: an owner pairs the native app at once (the code works before the
  // certificate exists), so the invitation is issued without waiting; it is only
  // re-issued when it came without a browser QR. This test used to expect waiting.
  it("issues only one code after the certificate is ready", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let state = "pending";
      handlers = { get_network_share: () => ({ tls: { state } }), create_share_invite: () => invitation };
      const target = render(ShareQrView, props);
      await settle();
      expect(calls.map(c => c.command)).toEqual(["get_network_share", "create_share_invite"]);
      state = "needsTrust";
      await vi.advanceTimersByTimeAsync(2000);
      await settle();
      expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe("1234 5678");
      // The invitation already had a QR: no second code is issued.
      expect(calls.filter(c => c.command === "create_share_invite")).toHaveLength(1);
    } finally { destroy?.(); destroy = undefined; vi.useRealTimers(); }
  });
  const link = { code: "ABCDEFGH", display: "ABCD-EFGH", url: "http://192.168.1.5:8788", link: "http://192.168.1.5:8788/#party=ABCDEFGH", qrSvg: "<svg id=\"pq\"></svg>", expiresAt: Math.floor(Date.now() / 1000) + 3600 };
  it("tells the host guest links use plain HTTP; the switch lives under Advanced, not in the party view", async () => {
    caps = { tauri: true };
    handlers = {
      get_party: () => ({ active: true, link: { ...link, plainHttp: true, plainHttpEnabled: true } }),
    };
    const target = render(ShareQrView, { role: "party", onclose: () => {} });
    await settle();
    expect(target.querySelector("[data-testid=plain-http-note]")!.textContent).toBe("Guest links use plain HTTP on your local network.");
    expect(target.querySelector("[data-testid=share-link]")!.textContent).toMatch(/^http:\/\/192\.168\.1\.5:8788\//);
    expect(target.querySelector("input[type=checkbox]")).toBeNull();
    expect(calls.some((c) => c.command === "set_network_share")).toBe(false);
  });
  it("says why there is no plain-HTTP guest link (no local network address)", async () => {
    caps = { tauri: true };
    handlers = {
      get_party: () => ({ active: true, link: { ...link, url: "https://host.local:8787", link: "https://host.local:8787/#party=ABCDEFGH", plainHttp: false, plainHttpEnabled: false, plainHttpReason: "no local network address was found" } }),
    };
    const target = render(ShareQrView, { role: "party", onclose: () => {} });
    await settle();
    expect(target.querySelector("[data-testid=plain-http-note]")!.textContent).toBe("No local network address was found. Guest links use HTTPS.");
  });
  it("shows no plain-HTTP note when a trusted certificate gives HTTPS links", async () => {
    caps = { tauri: true };
    handlers = {
      get_party: () => ({ active: true, link: { ...link, url: "https://host.ts.net:8787", link: "https://host.ts.net:8787/#party=ABCDEFGH", plainHttp: false, plainHttpEnabled: true, browserTrusted: true } }),
    };
    const target = render(ShareQrView, { role: "party", onclose: () => {} });
    await settle();
    expect(target.querySelector("[data-testid=plain-http-note]")).toBeNull();
  });
  it("never restarts a party just because its invite was opened after it ended", async () => {
    handlers = { get_party: () => ({ active: false }) };
    const target = render(ShareQrView, { ...props, role: "party" });
    await settle();
    expect(target.textContent).toContain("The party has ended.");
    expect(calls.map(c => c.command)).toEqual(["get_party"]);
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
  // Integration: the redesigned Pair view shows one QR and one 8-digit code.
  // While the certificate is pending the code works for the app and there is no
  // QR; when it is ready the code is re-issued (old one revoked) with the QR.
  it("shows the code at once and re-issues it with a browser QR when the certificate is ready", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let state = "pending";
      handlers = { get_network_share: () => ({ running: true, url: "https://host.local:8787", tls: { state } }), create_share_invite: () => (state === "ready" ? { ...owner, display: "5555 6666", qrSvg: "<svg data-browser></svg>" } : owner) };
      const target = render(ShareQrView, { role: "owner", onclose: () => {} });
      await settle();
      expect(target.querySelector("[data-browser]")).toBeNull();
      expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe("ABCD-EFGH");
      expect(target.textContent).toContain("Preparing the browser certificate");
      state = "ready";
      await vi.advanceTimersByTimeAsync(1000);
      await settle();
      expect(target.querySelector("[data-browser]")).not.toBeNull();
      expect(target.querySelector("[data-testid=share-code]")!.textContent).toBe("5555 6666");
      expect(target.textContent).not.toContain("needs a reachable DNS");
      expect(calls.filter(c => c.command === "create_share_invite")).toHaveLength(2);
      // No further re-issue once the QR exists.
      await vi.advanceTimersByTimeAsync(3000);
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
      // (Integration: the section keeps polling at its own interval, so the
      // security branch's "polling stops once ready" assertion no longer applies.)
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
    const target = render(NetworkShareSettings);
    await settle();
    const retry = [...target.querySelectorAll("button")].find((b) => /Retry saving Off/.test(b.textContent ?? ""))!;
    expect(retry.textContent).toContain("Retry saving Off");
    retry.click();
    await settle();
    expect(calls.find((c) => c.command === "set_network_share")?.args).toMatchObject({ enabled: false });
    expect([...target.querySelectorAll("button")].some((b) => /Retry saving Off/.test(b.textContent ?? ""))).toBe(false);
  });
});

describe("Share on network settings", () => {
  const ready = { ...running, enabled: true, acknowledged: true, configuredPort: 8787, tls: { state: "ready", message: "Ready: open https://192.168.1.5:8787" } };
  it("shows only the switch and Pair by default, with Advanced collapsed", async () => {
    handlers = { get_network_share: () => ready };
    const target = render(NetworkShareSettings);
    await settle();
    expect(target.querySelector<HTMLInputElement>("#network-share-toggle")!.checked).toBe(true);
    expect(target.querySelector("[data-testid=add-device]")).not.toBeNull();
    const advanced = target.querySelector<HTMLDetailsElement>("[data-testid=share-advanced]")!;
    expect(advanced.open).toBe(false);
    // Port, address, fingerprint and status are inside the collapsed section only.
    for (const text of ["Address", "Fingerprint", "SHA256:AB:CD", "https://192.168.1.5:8787"]) {
      expect(target.textContent!.replace(advanced.textContent!, "")).not.toContain(text);
    }
    expect(target.querySelector("[data-testid=share-status-line]")).toBeNull();
    expect(target.querySelector("input[type=number]")).toBeNull();
    advanced.querySelector<HTMLButtonElement>("#network-share-port")!.click();
    await settle();
    const options = [...document.querySelectorAll("[data-action] > span")].map((o) => o.firstChild!.textContent);
    expect(options).toEqual(["Automatic (8787)", "8787", "8443", "9443", "8080", "Custom…"]);
  });

  it("keeps the plain-HTTP guest link switch under Advanced and applies it through the shared tool", async () => {
    let state: Record<string, unknown> = { ...ready, plainHttpEnabled: true };
    handlers = {
      get_network_share: () => state,
      set_network_share: (args) => (state = { ...state, plainHttpEnabled: args?.plainHttp }),
    };
    const target = render(NetworkShareSettings);
    await settle();
    const advanced = target.querySelector<HTMLDetailsElement>("[data-testid=share-advanced]")!;
    const toggle = advanced.querySelector<HTMLInputElement>("[data-testid=plain-http-toggle]")!;
    expect(toggle.checked).toBe(true);
    expect(target.textContent!.replace(advanced.textContent!, "")).not.toContain("plain HTTP");
    toggle.checked = false;
    toggle.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(calls.find((c) => c.command === "set_network_share")!.args).toEqual({ enabled: true, plainHttp: false });
  });

  it("has no pairing entry points outside Settings: the indicator only opens Settings", async () => {
    handlers = { get_network_share: () => running };
    const target = render(ShareIndicator, { onOpen: () => {} });
    await settle();
    expect(target.querySelectorAll("button").length).toBe(1);
    expect(target.textContent).not.toMatch(/pair|party/i);
  });

  it("offers a custom port only after choosing Custom and restarts on the chosen port", async () => {
    let state: Record<string, unknown> = ready;
    handlers = {
      get_network_share: () => state,
      set_network_share: (args) => (state = { ...ready, port: args?.port, configuredPort: args?.port, portChosen: true, url: `https://192.168.1.5:${args?.port}` }),
    };
    const target = render(NetworkShareSettings);
    await settle();
    const port = target.querySelector<HTMLButtonElement>("#network-share-port")!;
    const choose = async (value: string) => {
      port.click();
      await settle();
      document.querySelector<HTMLButtonElement>(`[data-action="${value}"]`)!.click();
      await settle();
    };
    await choose("8443");
    expect(calls.find((c) => c.command === "set_network_share")!.args).toEqual({ enabled: true, acknowledged: false, port: 8443 });
    expect(port.getAttribute("aria-label")).toBe("Port: 8443");
    await choose("custom");
    expect(target.querySelector("input[type=number]")).not.toBeNull();
  });

  it("follows the server's real certificate state instead of a stale one", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let tls: Record<string, unknown> = { state: "pending", message: "Preparing the HTTPS certificate..." };
      handlers = { get_network_share: () => ({ ...ready, tls }) };
      const target = render(NetworkShareSettings, { intervalMs: 1000 });
      await settle();
      // Preparing is not an action for the user: no status line, Pair waits.
      expect(target.querySelector("[data-testid=share-status-line]")).toBeNull();
      expect(target.querySelector<HTMLButtonElement>("[data-testid=add-device]")!.disabled).toBe(false);
      tls = { state: "ready", message: "Ready: open https://192.168.1.5:8787" };
      await vi.advanceTimersByTimeAsync(1100);
      await settle();
      expect(target.querySelector("[data-testid=share-status-line]")).toBeNull();
      expect(target.textContent).not.toContain("Preparing");
      expect(target.querySelector<HTMLButtonElement>("[data-testid=add-device]")!.disabled).toBe(false);
      tls = { state: "needsTrust", message: "One step needed: trust this server's certificate once on each device, then open https://x" };
      await vi.advanceTimersByTimeAsync(1100);
      await settle();
      expect(target.querySelector("[data-testid=share-status-line]")!.textContent).toContain("approve the connection");
    } finally { destroy?.(); destroy = undefined; vi.useRealTimers(); }
  });

  it("shows saved Party permissions before a party starts without exposing the add interval", async () => {
    handlers = {
      get_network_share: () => ({ running: true, clients: [] }),
      get_party: () => ({ active: false, settings: { allowPlayNext: false, shareLibrary: false, skipMode: "vote", queueLimit: 5, rateLimitSeconds: 30 } }),
    };
    const target = render(NetworkShareSettings);
    await settle();
    expect(target.querySelector(".party-summary")?.textContent).toContain("Online search only · Play next off · Vote to skip");
    expect(target.querySelector("[data-testid=party-panel]")).toBeNull();
    target.querySelector<HTMLButtonElement>("#guest-permissions")!.click();
    await settle();
    target.querySelector<HTMLButtonElement>("#party-permissions-tab")!.click();
    await settle();
    const permissions = target.querySelector('[data-testid="party-panel"]');
    expect(permissions?.textContent).toContain("Saved music");
    expect(permissions?.textContent).not.toContain("Seconds between adds");
    expect(permissions?.textContent).not.toContain("Nobody has joined yet");
    expect(calls.some((call) => call.command === "party_start")).toBe(false);
  });

  it("keeps device, guest and party actions outside the collapsed Advanced panel", async () => {
    const guestLink = "https://burrata.example/#guest";
    let admitted = false;
    const partyLink = "https://burrata.example/#party=ABCDEFGH";
    handlers = {
      get_network_share: () => ({ ...ready, plainHttp: { enabled: false, reason: "no local network address was found" }, plainHttpEnabled: true }),
      get_guest_access: () => ({ policy: null, guests: [], link: guestLink, qrSvg: "<svg></svg>", admission: admitted ? { expiresAt: null, code: null } : null }),
      set_guest_access: () => { admitted = true; return {}; },
      list_collections: () => [],
      get_party: () => ({
        active: true,
        settings: { allowPlayNext: true, skipMode: "off", voteThreshold: null, queueLimit: 5, rateLimitSeconds: 30, explicitFilter: false, autoStart: false, shareLibrary: false },
        guests: [],
        link: { link: partyLink, qrSvg: "<svg></svg>", expiresAt: Math.floor(Date.now() / 1000) + 600 },
      }),
    };
    const target = render(NetworkShareSettings);
    await settle();
    const advanced = target.querySelector<HTMLDetailsElement>("[data-testid=share-advanced]")!;
    expect(advanced.open).toBe(false);
    const outside = (selector: string) => [...target.querySelectorAll<HTMLElement>(selector)]
      .filter((node) => !node.closest("details:not([open])"));
    expect(outside("button").map((b) => b.textContent?.trim())).toEqual(expect.arrayContaining([
      "+ Add a device", "Guest QR & link", "Party QR & link", "End party",
    ]));
    expect(outside("dl, select, [data-testid=party-panel], [data-testid=plain-http-problem]")).toHaveLength(0);
    expect(target.querySelector("[data-testid=party-panel]")).toBeNull();
    expect(advanced.querySelector("[data-testid=plain-http-problem]")).not.toBeNull();
    const visible = target.cloneNode(true) as HTMLElement;
    for (const closed of visible.querySelectorAll("details:not([open])")) closed.remove();
    expect(visible.textContent).not.toMatch(/fingerprint|certificate|tailnet|HTTPS|port\b/i);

    outside("button").find((button) => button.textContent?.trim() === "Guest QR & link")!.click();
    await settle();
    const invite = target.querySelector('[aria-labelledby="guest-link-title"]')!;
    expect(invite.querySelector("details")).toBeNull();
    expect(invite.querySelector("a")?.textContent).toBe(guestLink);
    expect(invite.textContent).toContain("Copy link");
    expect(calls.filter(({ command }) => command === "set_guest_access")).toHaveLength(1);
    target.querySelector<HTMLButtonElement>('[aria-labelledby="guest-link-title"] [aria-label="Close"]')!.click();
    await settle();
    target.querySelector<HTMLButtonElement>("[data-testid=party-qr]")!.click();
    await settle();
    expect(target.querySelector("[data-testid=share-link]")?.textContent).toBe(partyLink);
  });
  it("offers Start a party and opens its QR once the party starts", async () => {
    let active = false;
    const link = {
      link: "https://burrata.example/#party=ABCDEFGH",
      qrSvg: "<svg></svg>",
      expiresAt: Math.floor(Date.now() / 1000) + 600,
    };
    handlers = {
      get_network_share: () => ready,
      get_party: () => ({ active, settings: {}, link: active ? link : null }),
      party_start: () => { active = true; return { active, link }; },
    };
    const target = render(NetworkShareSettings);
    await settle();
    const start = target.querySelector<HTMLButtonElement>("[data-testid=party-start]")!;
    expect(start.textContent).toBe("Start a party");
    expect(target.querySelector("[data-testid=party-end]")).toBeNull();
    start.click();
    await settle();
    expect(calls.filter(({ command }) => command === "party_start")).toHaveLength(1);
    expect(target.querySelector("[data-testid=share-link]")?.textContent).toBe(link.link);
    expect(target.querySelector("[data-testid=party-end]")?.textContent).toBe("End party");
  });
  it("Pair opens one QR and one numeric code", async () => {
    handlers = {
      get_network_share: () => ready,
      create_share_invite: () => ({ role: "owner", code: "12345678", display: "1234 5678", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://192.168.1.5:8787", link: "https://192.168.1.5:8787/#pair=12345678&fp=SHA256:AB", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg id=\"pq\"></svg>", appQrSvg: null }),
    };
    const target = render(NetworkShareSettings);
    await settle();
    target.querySelector<HTMLButtonElement>("[data-testid=add-device]")!.click();
    await settle();
    expect(document.querySelectorAll(".share-qr svg").length).toBe(1);
    expect(document.querySelector("[data-testid=share-code]")!.textContent).toBe("1234 5678");
  });
});

describe("Share on network settings are one component on every platform", () => {
  const structure = (target: HTMLElement) => [
    target.querySelector("h2")?.textContent,
    ...[...target.querySelectorAll(".setting-row > span, .setting-row > label")].map((el) => el.textContent?.trim()),
    // Advanced may hold platform extras (the Android pairing link); everything outside it is identical.
    ...[...target.querySelectorAll("button")].filter((b) => !b.closest("[data-testid=share-advanced]")).map((b) => b.textContent?.trim()),
    target.querySelector("[data-testid=share-advanced] summary")?.textContent,
  ];
  it("desktop, web owner and the Android app render the same switch, Pair, Party and Advanced", async () => {
    const seen: unknown[][] = [];
    for (const [mode, setup] of [
      ["desktop", () => { caps = { tauri: true }; }],
      ["web owner", () => { caps = { tauri: false, web: true }; }],
      ["android", () => { caps = { tauri: false, web: true }; (globalThis as { __BURRATA_NATIVE_OUTPUT__?: boolean }).__BURRATA_NATIVE_OUTPUT__ = true; }],
    ] as const) {
      setup();
      handlers = { get_network_share: () => running, get_party: () => ({ active: false }) };
      const target = render(NetworkShareSettings);
      await settle();
      seen.push(structure(target));
      expect(target.querySelector("[data-testid=party-start]"), mode).not.toBeNull();
      destroy?.(); document.body.innerHTML = "";
      delete (globalThis as { __BURRATA_NATIVE_OUTPUT__?: boolean }).__BURRATA_NATIVE_OUTPUT__;
    }
    expect(seen[1]).toEqual(seen[0]);
    expect(seen[2]).toEqual(seen[0]);
  });
});
