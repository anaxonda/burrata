// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let handlers: Record<string, (args?: Record<string, unknown>) => unknown> = {};
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(args);
  },
}));
import DeviceSyncSettings from "./DeviceSyncSettings.svelte";
import { categoriesLabel, outcomeLabel, peerLine, suggestedHub, syncedViaLine, type DeviceSyncStatus } from "./lib/device-sync";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; handlers = {}; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(DeviceSyncSettings, { target, props: { intervalMs: 600000, ...props } });
  destroy = () => unmount(instance);
  return target;
}
const base: DeviceSyncStatus = { peers: [], incoming: [], outgoing: [] };
const buttons = (t: HTMLElement) => Array.from(t.querySelectorAll("button"));

describe("device sync helpers", () => {
  it("suggests a reachable, unlinked hub first", () => {
    const status: DeviceSyncStatus = { ...base, candidates: [
      { peer: "a", name: "Laptop", reachable: true, hub: false },
      { peer: "b", name: "Home server", reachable: true, hub: true },
    ] };
    expect(suggestedHub(status)?.name).toBe("Home server");
    expect(suggestedHub({ ...status, peers: [{ peerId: "x", name: "home server", state: "active", categories: ["library"] }] })).toBeNull();
    expect(suggestedHub({ ...status, candidates: [{ peer: "b", name: "Home server", reachable: false, hub: true }] })).toBeNull();
  });
  it("describes categories, peers and routes", () => {
    expect(categoriesLabel(["library", "connections"])).toBe("Library data and Connections");
    expect(categoriesLabel(["sources"])).toBe("Source matches");
    const now = Date.parse("2026-12-12T12:00:00Z");
    expect(peerLine({ peerId: "1", name: "P", state: "active", categories: ["library"], lastSyncAt: "2026-12-12T11:58:00Z", pendingLocal: 3, conflictsResolved: 1 }, now))
      .toBe("Last sync 2 min ago · 3 changes waiting · 1 conflict resolved");
    expect(peerLine({ peerId: "1", name: "P", state: "active", categories: ["library"], pendingLocal: 40, syncing: { received: 1500, sent: 500, rounds: 4 } }, now))
      .toBe("Syncing: 1,500 received, 500 sent · 40 still to send");
    expect(peerLine({ peerId: "1", name: "P", state: "active", categories: ["library"], syncing: null }, now)).toContain("Last sync");
    expect(peerLine({ peerId: "1", name: "P", state: "offline", categories: [] }, now)).toContain("Offline");
    expect(peerLine({ peerId: "1", name: "P", state: "stopped", categories: [] }, now)).toContain("Nothing was deleted");
    expect(syncedViaLine({ ...base, syncedVia: ["Home server"] })).toBe("Synced via Home server");
    expect(syncedViaLine(base)).toBeNull();
  });
  it("words connection outcomes without any secret", () => {
    expect(outcomeLabel("youtube", "sign-in-needed")).toBe("Sign in to YouTube on this device");
    expect(outcomeLabel("jellyfin", "created-key")).toContain("new key");
    expect(outcomeLabel("jellyfin", "copied-with-note")).toContain("Sign in again");
  });
});

describe("Sync with another device settings", () => {
  it("is hidden when the host has no device sync", async () => {
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=device-sync]")).toBeNull();
  });

  it("suggests the hub, then sends a request with the chosen categories", async () => {
    handlers = {
      get_device_sync_status: () => ({ ...base, candidates: [{ peer: "srv", name: "Home server", reachable: true, hub: true }] }),
      start_device_sync: () => ({ state: "awaiting-code" }),
    };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=hub-suggestion]")?.textContent).toContain("Home server");
    buttons(target).find((b) => b.textContent?.includes("Sync through Home server"))!.click();
    await settle();
    const boxes = Array.from(target.querySelectorAll<HTMLInputElement>(".sync-pick input[type=checkbox]"));
    expect(boxes.map((b) => b.checked)).toEqual([true, true, true, true, true]);
    boxes[1].click(); // switch play history off for this device
    await settle();
    buttons(target).find((b) => b.textContent === "Send request")!.click();
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")?.args).toEqual({ action: "request", peer: "srv", categories: ["library", "settings", "connections", "sources"] });
  });

  it("shows the hub badge and 'Synced via', and turns a link off", async () => {
    handlers = {
      get_device_sync_status: () => ({ ...base, syncedVia: ["Home server"], peers: [
        { peerId: "srv", name: "Home server", state: "active", categories: ["library"], hub: true, pendingLocal: 0 },
      ] }),
      stop_device_sync: () => ({ state: "stopped" }),
    };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=hub-badge]")?.textContent).toBe("hub");
    expect(target.querySelector("[data-testid=synced-via]")?.textContent).toBe("Synced via Home server");
    buttons(target).find((b) => b.textContent === "Turn off")!.click();
    await settle();
    expect(calls.find((c) => c.command === "stop_device_sync")?.args).toEqual({ peer: "srv" });
  });

  it("accepts an incoming request and shows its code only after accepting", async () => {
    let accepted = false;
    handlers = {
      get_device_sync_status: () => ({ ...base, incoming: [{ peerId: "p", name: "Phone", categories: ["library"], accepted, code: accepted ? "123456" : null }] }),
      start_device_sync: () => { accepted = true; return { state: "accepted" }; },
    };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=sync-code]")).toBeNull();
    buttons(target).find((b) => b.textContent === "Accept")!.click();
    await settle();
    expect(target.querySelector("[data-testid=sync-code]")?.textContent).toBe("123456");
    expect(calls.find((c) => c.command === "start_device_sync")?.args).toEqual({ action: "accept", peer: "p" });
  });

  it("confirms with the typed code and surfaces failures", async () => {
    handlers = {
      get_device_sync_status: () => ({ ...base, outgoing: [{ peerId: "srv", name: "Home server", categories: ["library"] }] }),
      start_device_sync: () => { throw new Error("that code is wrong"); },
    };
    const target = render();
    await settle();
    const input = target.querySelector<HTMLInputElement>("[data-testid=awaiting-code] input")!;
    input.value = "000000";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    buttons(target).find((b) => b.textContent === "Confirm")!.click();
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")?.args).toEqual({ action: "confirm", peer: "srv", code: "000000" });
    expect(target.querySelector("[role=alert]")?.textContent).toContain("that code is wrong");
  });

  it("lists the Trash and restores an item", async () => {
    handlers = {
      get_device_sync_status: () => ({ ...base, trash: [{ kind: "playlist", key: "p1", label: "Road trip", deletedAtMs: 1 }] }),
      start_device_sync: () => ({ restored: true }),
    };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=sync-trash]")?.textContent).toContain("Road trip");
    buttons(target).find((b) => b.textContent === "Restore")!.click();
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")?.args).toEqual({ action: "restore", kind: "playlist", key: "p1" });
  });

  it("removes a device from the group", async () => {
    handlers = {
      get_device_sync_status: () => ({ ...base, peers: [{ peerId: "ph", name: "Phone", state: "active", categories: ["library"] }] }),
      start_device_sync: () => ({ state: "removed" }),
    };
    const target = render();
    await settle();
    buttons(target).find((b) => b.textContent === "Remove from group")!.click();
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")?.args).toEqual({ action: "removeDevice", peer: "ph" });
  });

  it("always says YouTube is not copied and lists connection outcomes", async () => {
    handlers = { get_device_sync_status: () => ({ ...base, connections: [{ provider: "jellyfin", outcome: "created-key" }] }) };
    const target = render();
    await settle();
    expect(target.textContent).toContain("YouTube sign-in is never copied");
    expect(target.querySelector("[data-testid=connection-outcomes]")?.textContent).toContain("new key");
  });
});

describe("pairing another device", () => {
  it("pairs from the typed number alone, with no address, and keeps address and code under Advanced", async () => {
    handlers = {
      get_device_sync_status: () => base,
      start_device_sync: () => ({ peer: "p1" }),
    };
    const target = render();
    await settle();
    buttons(target).find((b) => b.textContent === "Pair another device")!.click();
    await tick();
    expect(target.querySelector<HTMLDetailsElement>("[data-testid=sync-pair-advanced]")!.open).toBe(false);
    const number = target.querySelector<HTMLInputElement>("[data-testid=pair-number]")!;
    number.value = "1234 5678";
    number.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")!.args).toEqual({ action: "pairPeer", code: "12345678" });
    expect(target.querySelector("[data-testid=pair-number]")).toBeNull();
  });
  it("redeems the address and code through the pairPeer action and clears the form", async () => {
    handlers = {
      get_device_sync_status: () => base,
      start_device_sync: () => ({ peer: "p1" }),
    };
    const target = render();
    await settle();
    buttons(target).find((b) => b.textContent === "Pair another device")!.click();
    await tick();
    const address = target.querySelector<HTMLInputElement>('input[aria-label="Other device address"]')!;
    const code = target.querySelector<HTMLInputElement>('input[aria-label="Pairing code"]')!;
    address.value = "https://192.168.1.5:7878";
    address.dispatchEvent(new Event("input", { bubbles: true }));
    code.value = "ABCD-EFGH";
    code.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    buttons(target).find((b) => b.textContent === "Pair")!.click();
    await settle();
    const sent = calls.find((c) => c.command === "start_device_sync");
    expect(sent?.args).toEqual({ action: "pairPeer", address: "https://192.168.1.5:7878", code: "ABCD-EFGH" });
    expect(target.querySelector('input[aria-label="Pairing code"]')).toBeNull();
  });
});

describe("approving a device that only a server vouched for", () => {
  it("asks the owner and sends approveDevice", async () => {
    handlers = {
      get_device_sync_status: () => ({ ...base, pendingApproval: [{ deviceId: "d2", name: "Tablet", fingerprint: "aaaa-bbbb-cccc-dddd-eeee-ffff" }] }),
      start_device_sync: () => ({ approved: "d2" }),
    };
    const target = render();
    await settle();
    expect(target.querySelector('[data-testid="pending-approval"]')?.textContent).toContain("aaaa-bbbb-cccc-dddd-eeee-ffff");
    buttons(target).find((b) => b.textContent === "Approve Tablet")!.click();
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")?.args).toEqual({ action: "approveDevice", peer: "d2" });
  });
});
