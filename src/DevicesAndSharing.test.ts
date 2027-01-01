// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Use the same client signals as the compiled component.
import { get, set, state as signal } from "svelte/internal/client";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let handlers: Record<string, (args?: Record<string, unknown>) => unknown> = {};
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true, remoteServer: true }),
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(args);
  },
}));
import DevicesAndSharing from "./DevicesAndSharing.svelte";
import ServerDownloadSettings from "./ServerDownloadSettings.svelte";
import { pickChoice } from "./test-choice";

let destroy: (() => void) | undefined;
import { answerConfirm, confirmState } from "./lib/confirm.svelte";
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(props: { active?: boolean } = {}) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(DevicesAndSharing, { target, props });
  destroy = () => unmount(instance);
  return target;
}
const click = (el: Element | null) => (el as HTMLElement).click();
const text = (el: Element | null) => el?.textContent?.replace(/\s+/g, " ").trim();
const base = { running: true, enabled: true, acknowledged: true, port: 8787, url: "https://192.168.1.5:8787", fingerprint: "SHA256:AB", tls: { state: "ready" } };
const phone = { id: "1", name: "Phone", tier: "control", guest: false, lastUsedAt: 1, connected: true, syncAllowed: true };
const tablet = { id: "2", name: "Tablet", tier: "read", guest: false, lastUsedAt: 1, connected: false };
const syncStatus = { peers: [{ peerId: "p1", name: "Studio server", state: "active", categories: ["library"], hub: true }], incoming: [], outgoing: [] };

function standard(extra: Record<string, (args?: Record<string, unknown>) => unknown> = {}) {
  handlers = {
    get_network_share: () => ({ ...base, clients: [phone, tablet] }),
    get_device_sync_status: () => syncStatus,
    get_party: () => ({ active: false, settings: {} }),
    remote_status: () => ({ paired: true, enabled: false, name: "Studio", address: "https://100.64.0.2:7878", tier: "read" }),
    remote_forget: () => ({ paired: false, enabled: false }),
    update_paired_device: () => ({ set: {} }),
    set_device_sync_access: () => ({ set: {} }),
    revoke_paired_device: () => ({ revoked: true }),
    stop_device_sync: () => ({}),
    ...extra,
  };
}
const rowOf = (target: Element, name: string) => [...target.querySelectorAll("[data-testid=device-row]")].find((row) => row.textContent?.includes(name))!;
const menuItem = (row: Element, label: string) => [...row.querySelectorAll("label, button")].find((el) => el.textContent?.includes(label))!;

describe("Devices and Sharing", () => {
  it("pauses both polls while the tab or document is hidden and refreshes when visible", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    const active = signal(true);
    standard({ get_network_share: () => ({ ...base, tls: { state: "pending" } }) });
    const reads = (tool: string) => calls.filter(({ command }) => command === tool).length;
    const setVisibility = (value: DocumentVisibilityState) => {
      visibility.mockReturnValue(value);
      document.dispatchEvent(new Event("visibilitychange"));
    };
    try {
      render({ get active() { return get(active); } });
      await tick();
      await vi.advanceTimersByTimeAsync(6000);
      expect(reads("get_network_share")).toBe(0);
      expect(reads("get_device_sync_status")).toBe(0);

      setVisibility("visible");
      await vi.advanceTimersByTimeAsync(0);
      expect(reads("get_device_sync_status")).toBe(1);
      await vi.advanceTimersByTimeAsync(2000);
      expect(reads("get_network_share")).toBe(2);
      expect(reads("get_device_sync_status")).toBe(1);

      set(active, false);
      await vi.advanceTimersByTimeAsync(6000);
      expect(reads("get_network_share")).toBe(2);
      expect(reads("get_device_sync_status")).toBe(1);
      set(active, true);
      await vi.advanceTimersByTimeAsync(0);
      expect(reads("get_network_share")).toBe(3);
      expect(reads("get_device_sync_status")).toBe(2);

      setVisibility("hidden");
      await vi.advanceTimersByTimeAsync(6000);
      expect(reads("get_network_share")).toBe(3);
      expect(reads("get_device_sync_status")).toBe(2);
    } finally {
      visibility.mockRestore();
      vi.useRealTimers();
    }
  });

  it("polls pending TLS without overlapping full refreshes and follows a slow poll with a post-action read", async () => {
    vi.useFakeTimers();
    let finishInitialSync!: (value: typeof syncStatus) => void;
    let syncReads = 0;
    standard({
      get_network_share: () => ({ ...base, tls: { state: "pending" } }),
      get_device_sync_status: () => ++syncReads === 1
        ? new Promise<typeof syncStatus>(resolve => { finishInitialSync = resolve; })
        : { ...syncStatus, connectionsEnabled: false },
      start_device_sync: () => ({}),
    });
    try {
      const target = render();
      await tick();
      await vi.advanceTimersByTimeAsync(4500);
      expect(syncReads).toBe(1);
      expect(calls.filter(({ command }) => command === "get_network_share")).toHaveLength(3);

      const signIns = target.querySelector<HTMLInputElement>(".devices-connections-switch input")!;
      signIns.click();
      await vi.advanceTimersByTimeAsync(0);
      expect(calls).toContainEqual({ command: "start_device_sync", args: { action: "setConnections", enabled: false } });
      expect(syncReads).toBe(1);

      finishInitialSync(syncStatus);
      await vi.advanceTimersByTimeAsync(0);
      await tick();
      expect(syncReads).toBe(2);
      expect(signIns.checked).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("lists download-only grants under downloads, not among real devices", async () => {
    const downloadGrant = { ...tablet, id: "download-1", name: "Desktop downloads", tier: "downloads" };
    const phoneWithDownloads = {
      ...phone,
      access: { permissions: { downloadOnServer: true, syncLibrary: true }, available: { downloads: true, syncLibrary: true } },
    };
    standard({ get_network_share: () => ({ ...base, clients: [phoneWithDownloads, downloadGrant] }) });
    const devices = render();
    const downloads = document.createElement("div");
    document.body.append(downloads);
    const instance = mount(ServerDownloadSettings, { target: downloads, props: { autoPick: true, onAutoPick: () => {}, manageIncoming: true } });
    try {
      await settle();
      expect(rowOf(devices, "Phone")).toBeDefined();
      expect(devices.textContent).not.toContain("Desktop downloads");
      expect(downloads.textContent).not.toContain("Phone");
      click(downloads.querySelector('[aria-label="Remove download access for Desktop downloads"]'));
      await settle();
      expect(calls.some((entry) => entry.command === "revoke_paired_device")).toBe(false);
      expect(confirmState.current?.title).toBe("Remove access for Desktop downloads?");
      answerConfirm(true);
      await settle();
      expect(calls.filter((entry) => entry.command === "revoke_paired_device")).toEqual([
        { command: "revoke_paired_device", args: { deviceId: downloadGrant.id } },
      ]);
      expect(downloads.textContent).not.toContain("Desktop downloads");
    } finally {
      await unmount(instance);
    }
  });

  it("requires an explicit AI key opt-in and respects the sign-in switch", async () => {
    let enabled = false;
    standard({
      get_device_sync_status: () => enabled ? { ...syncStatus, connectionsEnabled: false, syncAiKey: true,
        connections: [{ provider: "lyrics_translation", outcome: "copied" }] } : syncStatus,
      start_device_sync: () => { enabled = true; },
    });
    const target = render();
    await settle();
    const ai = target.querySelector<HTMLInputElement>("#sync-ai-key")!;
    expect(target.querySelector("#sync-ai-key-hint")?.textContent).toContain("A hub that already has the key can still forward it until it learns you turned sharing off.");
    expect(ai.checked).toBe(false);
    ai.click();
    await settle();
    expect(calls).toContainEqual({ command: "start_device_sync", args: { action: "setAiKey", enabled: true } });
    expect(ai.disabled).toBe(true);
    expect(text(target)).toContain("AI key: copied");
  });

  it("opts this device into Jellyfin without changing its other provider choices", async () => {
    standard({ get_device_sync_status: () => ({ ...syncStatus, connectionProviders: ["spotify"] }), start_device_sync: () => ({}) });
    const target = render();
    await settle();
    const jellyfin = target.querySelector<HTMLInputElement>('[aria-label="Receive Jellyfin"]')!;
    expect(jellyfin.checked).toBe(false);
    jellyfin.click();
    await settle();
    expect(calls).toContainEqual({ command: "start_device_sync", args: { action: "useConnections", providers: ["spotify", "jellyfin"] } });
  });

  it("keeps invitations visible and network settings inside this device’s Manage control", async () => {
    standard();
    const target = render();
    await settle();
    expect(target.querySelectorAll("h2")).toHaveLength(0);
    expect(text(target)).toContain("Your devices");
    expect(target.textContent).toContain("This computer");
    expect(text(target)).toContain("Visible on: Local network · on");
    expect(target.querySelector<HTMLInputElement>("#network-share-toggle")!.checked).toBe(true);
    expect(target.querySelector("[data-testid=add-device]")!.textContent).toBe("+ Add a device");
    const start = target.querySelector("[data-testid=party-start]")!;
    expect(start.closest("[hidden]")).toBeNull();
    const manage = target.querySelector<HTMLDetailsElement>("[data-testid=manage-this-device]")!;
    expect(manage.open).toBe(false);
    expect(target.querySelector("#network-share-toggle")!.closest("details")).toBe(manage);
    expect(target.querySelectorAll(".sharing-card")).toHaveLength(1);
    const shared = target.querySelector('[aria-labelledby="guests-parties-title"]')!;
    expect(shared.querySelector("h3")?.textContent).toBe("Guests & parties");
    expect(shared.contains(start)).toBe(true);
    expect(shared.querySelector("[data-testid=guest-start]")).not.toBeNull();
    expect([...shared.querySelectorAll("button")].filter(button => text(button) === "Permissions")).toHaveLength(1);
    click(menuItem(target, "Guest QR & link"));
    await settle();
    expect(target.querySelector("#guest-link-title")).not.toBeNull();
    expect(target.querySelector('[aria-label="Invite a guest"]')).toBeNull();
    expect(target.querySelector<HTMLDetailsElement>("[data-testid=share-advanced]")!.open).toBe(false);
    for (const gone of ["Share on network", "Sync with another device", "Connect to another Burrata", "Pair another device"]) expect(target.textContent).not.toContain(gone);
  });

  it("shows the reason without the tool code when a guest invitation cannot start sharing", async () => {
    standard({
      get_network_share: () => ({ running: false, acknowledged: false }),
      set_network_share: () => { throw new Error("OPERATION_FAILED: Port in use."); },
      get_guest_access: () => ({ policy: null }),
    });
    const target = render();
    await settle();
    click(menuItem(target, "Guest QR & link"));
    await settle();
    expect(text(target)).toContain("Port in use.");
    expect(text(target)).not.toContain("OPERATION_FAILED");
  });

  it("starts visibility from the explicit first-use guest action, without a second start button", async () => {
    let running = false;
    standard({
      get_network_share: () => ({ running, acknowledged: false }),
      set_network_share: () => { running = true; return base; },
      get_guest_access: () => ({ policy: null, link: running ? "https://burrata.example/#guest" : null }),
      set_guest_access: () => ({}),
    });
    const target = render();
    await settle();
    expect(text(target)).toContain("starts sharing on your network");
    click(menuItem(target, "Guest QR & link"));
    await settle();
    expect(calls).toContainEqual({ command: "set_network_share", args: { enabled: true, acknowledged: true } });
    expect(calls.filter(c => c.command === "set_guest_access")).toHaveLength(1);
    expect(target.querySelector(".network-share-confirm")).toBeNull();
  });

  it("waits for the existing TLS readiness update and admits once without another tap", async () => {
    vi.useFakeTimers();
    let ready = false;
    standard({
      get_network_share: () => ({ ...base, tls: { state: ready ? "ready" : "pending" } }),
      get_guest_access: () => ({ policy: null, link: ready ? "https://burrata.example/#guest" : null }),
      set_guest_access: () => ({}),
    });
    try {
      const target = render();
      await vi.advanceTimersByTimeAsync(0);
      click(menuItem(target, "Guest QR & link"));
      await vi.advanceTimersByTimeAsync(0);
      expect(text(target.querySelector("dialog"))).toContain("Preparing guest link");
      expect(calls.filter(c => c.command === "set_guest_access")).toHaveLength(0);
      ready = true;
      await vi.advanceTimersByTimeAsync(2100);
      expect(calls.filter(c => c.command === "set_guest_access")).toHaveLength(1);
    } finally { vi.useRealTimers(); }
  });

  it("Guest QR admits guests once and Party waits for an explicit start", async () => {
    let admission: { expiresAt: number | null; code: string | null } | null = null;
    let partyActive = false;
    const grantCommands = () => calls.filter(({ command }) => command === "set_guest_access" || command === "party_start" || command === "give_guest_lasting_access");
    const savedPolicy = { library: { mode: "all", playlists: [] }, editPlaylists: { mode: "all", playlists: [] }, playback: "full", searchOnline: true, browserPlaylists: true, savePlaylistsOnServer: true, exportPlaylists: true, saveToDevice: true, downloadOnServer: true, spotify: "search", youtube: "playlists", duration: "untilStopped", requireCode: true };
    standard({
      get_guest_access: () => ({
        policy: savedPolicy,
        guests: [], link: "https://burrata.example/#guest", qrSvg: "<svg></svg>", admission,
      }),
      list_collections: () => [],
      set_guest_access: (args) => { if (args?.admission === "start") admission = { expiresAt: null, code: null }; return {}; },
      get_party: () => ({ active: partyActive, settings: {} }),
      party_start: () => { partyActive = true; return { active: true, settings: {} }; },
    });
    const target = render();
    await settle();
    expect(grantCommands()).toEqual([]);

    click(menuItem(target, "Guest QR & link"));
    await settle();
    const opened = target.querySelector("dialog")!;
    expect(opened.querySelector("a")?.textContent).toBe("https://burrata.example/#guest");
    expect(opened.querySelector("details")).toBeNull();
    expect(calls.filter(({ command }) => command === "set_guest_access")).toEqual([
      { command: "set_guest_access", args: { permissions: { ...savedPolicy, playback: "none", canStartParty: false, beats: false, aiMatching: true, connectedServices: true, removeSongs: false }, admission: "start" } },
    ]);
    expect(calls.filter(({ command }) => command === "set_guest_access")).toHaveLength(1);
    expect(calls.findIndex(({ command }) => command === "set_guest_access")).toBeGreaterThan(calls.findIndex(({ command }) => command === "get_guest_access"));
    expect(calls.some(({ command }) => command === "party_start")).toBe(false);
    click(target.querySelector('dialog [aria-label="Close"]'));
    await settle();
    expect(target.querySelector("dialog")).toBeNull();

    const start = target.querySelector("[data-testid=party-start]")!;
    expect(start.closest("[hidden]")).toBeNull();
    expect(calls.filter(({ command }) => command === "set_guest_access")).toHaveLength(1);
    expect(calls.filter(({ command }) => command === "party_start")).toEqual([]);
    click(start);
    await settle();
    expect(calls.filter(({ command }) => command === "party_start")).toHaveLength(1);
  });

  it("keeps an active party manageable without opening Invite", async () => {
    let active = true;
    standard({
      get_party: () => ({ active, settings: { skipMode: "off", queueLimit: 3, rateLimitSeconds: 20 }, guests: [] }),
      party_end: () => { active = false; return {}; },
    });
    const target = render();
    await settle();
    const end = target.querySelector("[data-testid=party-end]")!;
    expect(end.closest("[hidden]")).toBeNull();
    expect(target.querySelector('[aria-label="Invite a guest"]')).toBeNull();
    click(end);
    await settle();
    expect(calls.some((c) => c.command === "party_end")).toBe(false);
    answerConfirm(true);
    await settle();
    expect(calls.some(({ command }) => command === "party_end")).toBe(true);
    expect(target.querySelector("[data-testid=party-end]")).toBeNull();
  });

  it("lists paired and synced devices with a status line each (syncing ones first, in their group)", async () => {
    standard();
    const target = render();
    await settle();
    const rows = [...target.querySelectorAll("[data-testid=device-row]")].map((row) => [row.querySelector(".devices-name")!.textContent, text(row.querySelector("[data-testid=device-status]"))]);
    expect(rows).toEqual([
      ["Phone", "Sync on · Can play music here"],
      ["Studio server", "Remote · Sync on"],
      ["Tablet", "Paired"],
      ["Studio", "Remote library · Linked"],
    ]);
  });

  it("the menu switches sync and control through the shared tools", async () => {
    standard();
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Tablet"), "Manage"));
    await settle();
    click(menuItem(rowOf(target, "Tablet"), "Allow it to control playback here").querySelector("input"));
    await settle();
    expect(calls.find((c) => c.command === "update_paired_device")!.args).toEqual({ deviceId: "2", access: { permissions: { playback: "full" } } });
    // A read-only device cannot be given sync; a control one can be switched off.
    expect(menuItem(rowOf(target, "Tablet"), "Sync").querySelector("input")!.disabled).toBe(true);
    click(menuItem(rowOf(target, "Phone"), "Manage"));
    await settle();
    click(menuItem(rowOf(target, "Phone"), "Sync").querySelector("input"));
    await settle();
    expect(calls.find((c) => c.command === "set_device_sync_access")!.args).toEqual({ deviceId: "1", allowed: false });
  });

  it("renames THIS device inline through set_device_name", async () => {
    let name = "studio-pc";
    standard({
      get_device_name: () => ({ name, default: "studio-pc", custom: name !== "studio-pc" }),
      set_device_name: (args) => { name = String(args?.name); return {}; },
    });
    const target = render();
    await settle();
    expect(text(target.querySelector("[data-testid=own-device-name]"))).toBe("studio-pc");
    click(target.querySelector("[data-testid=own-name-edit]"));
    await tick();
    const input = target.querySelector("[data-testid=own-name-input]") as HTMLInputElement;
    expect(input.placeholder).toBe("studio-pc");
    input.value = "Lena's laptop";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    (input.closest("form") as HTMLFormElement).dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(calls).toContainEqual({ command: "set_device_name", args: { name: "Lena's laptop" } });
    expect(text(target.querySelector("[data-testid=own-device-name]"))).toBe("Lena's laptop");
    expect(target.querySelector("[data-testid=own-name-input]")).toBeNull();
  });

  it("renames a device through the shared tool", async () => {
    standard();
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Phone"), "Manage"));
    await settle();
    click(menuItem(rowOf(target, "Phone"), "Rename"));
    await settle();
    const input = target.querySelector<HTMLInputElement>("input[aria-label='Device name']")!;
    input.value = "Kitchen phone";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    click([...target.querySelectorAll("button")].find((b) => b.textContent === "Save")!);
    await settle();
    expect(calls.find((c) => c.command === "update_paired_device" && c.args?.name)!.args).toEqual({ deviceId: "1", name: "Kitchen phone" });
  });

  it("removing asks first, then revokes the paired device", async () => {
    standard();
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Tablet"), "Manage"));
    await settle();
    click(menuItem(rowOf(target, "Tablet"), "Remove"));
    await settle();
    expect(calls.some((c) => c.command === "revoke_paired_device")).toBe(false);
    expect(confirmState.current?.title).toBe("Remove Tablet?");
    answerConfirm(true);
    await settle();
    expect(calls.find((c) => c.command === "revoke_paired_device")!.args).toEqual({ deviceId: "2" });
  });

  it("explains a changed identity and replaces it only through its own button", async () => {
    const waiting = { peerId: "d1", name: "Phone", categories: ["library"] };
    let changed = true;
    standard({
      get_device_sync_status: () => ({ peers: [],
        incoming: [{ ...waiting, accepted: false, identityChanged: changed }],
        outgoing: [{ ...waiting, peerId: "d2", name: "Server", identityChanged: changed }] }),
      start_device_sync: () => ({}),
    });
    const target = render();
    await settle();
    expect(target.querySelectorAll("[data-testid=identity-changed]").length).toBe(2);
    const button = (label: string) => [...target.querySelectorAll("button")].find((b) => b.textContent === label)!;
    expect(button("Accept")).toBeUndefined();
    changed = false;
    click(button("Replace and accept"));
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")!.args).toEqual({ action: "accept", peer: "d1", replaceIdentity: true });
    // An ordinary request looks and works as before.
    expect(target.querySelector("[data-testid=identity-changed]")).toBeNull();
    calls.length = 0;
    click(button("Accept"));
    await settle();
    expect(calls.find((c) => c.command === "start_device_sync")!.args).toEqual({ action: "accept", peer: "d1" });
  });

  it("Add a device turns sharing on first (after the one-time question), then shows the QR and the number together", async () => {
    let on = false;
    handlers = {
      get_network_share: () => (on ? { ...base, clients: [] } : { running: false, enabled: false, acknowledged: false }),
      get_device_sync_status: () => ({ peers: [], incoming: [], outgoing: [] }),
      get_party: () => ({ active: false, settings: {} }),
      set_network_share: () => { on = true; return { ...base, clients: [] }; },
      create_share_invite: () => ({ role: "owner", code: "12345678", display: "1234 5678", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://x", link: "https://x/#pair=1", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg id=\"q\"></svg>", appQrSvg: null }),
    };
    const target = render();
    await settle();
    click(target.querySelector("[data-testid=add-device]"));
    await settle();
    expect(target.querySelector("[role=alertdialog]")).not.toBeNull();
    click([...target.querySelectorAll("button")].find((b) => b.textContent === "Start sharing")!);
    await settle();
    expect(calls.find((c) => c.command === "set_network_share")!.args).toMatchObject({ enabled: true, acknowledged: true });
    expect(document.querySelector("#share-qr-title")!.textContent).toBe("Add a device");
    expect(document.querySelector("svg#q")).not.toBeNull();
    expect(document.querySelector("[data-testid=share-code]")!.textContent).toBe("1234 5678");
    expect(document.querySelector("input[inputmode=numeric]")).not.toBeNull();
  });

  it("an eligible device that joins gets one question with sync and control on, then applies the answers", async () => {
    let clients: unknown[] = [];
    standard({
      get_network_share: () => ({ ...base, clients }),
      create_share_invite: () => ({ role: "owner", code: "12345678", display: "1234 5678", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://x", link: "https://x/#pair=1", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: null }),
    });
    handlers.get_device_sync_status = () => ({ peers: [], incoming: [], outgoing: [] });
    const target = render();
    await settle();
    click(target.querySelector("[data-testid=add-device]"));
    await settle();
    clients = [{ id: "9", name: "Laptop", tier: "control", guest: false, lastUsedAt: 1, connected: true }];
    for (let i = 0; i < 3 && !document.querySelector("[data-testid=device-added]"); i++) { await new Promise((r) => setTimeout(r, 1100)); await settle(); }
    const question = document.querySelector("[data-testid=device-added]")!;
    expect(question).not.toBeNull();
    const [sync, control] = [...question.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];
    expect([sync.checked, control.checked]).toEqual([true, true]);
    control.click();
    click(question.querySelector("button"));
    await settle();
    expect(calls.find((c) => c.command === "set_device_sync_access")!.args).toEqual({ deviceId: "9", allowed: true });
    expect(calls.find((c) => c.command === "update_paired_device")!.args).toEqual({ deviceId: "9", access: { permissions: { playback: "none" } } });
  });

  it("after pairing, Add another device shows a fresh code", async () => {
    let clients: unknown[] = [];
    let n = 0;
    standard({
      get_network_share: () => ({ ...base, clients }),
      create_share_invite: () => { n += 1; return { role: "owner", code: `1234567${n}`, display: `1234 567${n}`, expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://x", link: "https://x/#pair=1", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: null }; },
    });
    handlers.get_device_sync_status = () => ({ peers: [], incoming: [], outgoing: [] });
    const target = render();
    await settle();
    click(target.querySelector("[data-testid=add-device]"));
    await settle();
    expect(document.querySelector("[data-testid=share-code]")!.textContent).toBe("1234 5671");
    clients = [{ id: "9", name: "Laptop", tier: "control", guest: false, lastUsedAt: 1, connected: true, syncAllowed: true }];
    for (let i = 0; i < 3 && !document.querySelector("[data-testid=add-another]"); i++) { await new Promise((r) => setTimeout(r, 1100)); await settle(); }
    click(document.querySelector("[data-testid=add-another]"));
    await settle();
    expect(document.querySelector("[data-testid=share-code]")!.textContent).toBe("1234 5672");
    expect(document.querySelector("[data-testid=device-added]")).toBeNull();
  });

  it("starting a party turns sharing on first", async () => {
    let on = false;
    handlers = {
      get_network_share: () => (on ? { ...base, clients: [] } : { running: false, enabled: false, acknowledged: true }),
      get_device_sync_status: () => ({ peers: [], incoming: [], outgoing: [] }),
      get_party: () => ({ active: false, settings: {} }),
      set_network_share: () => { on = true; return { ...base, clients: [] }; },
      party_start: () => ({ active: true, settings: {}, guests: [], link: { code: "c", display: "d", url: "https://x", link: "https://x/#party=1", expiresAt: 9999999999, qrSvg: "<svg></svg>" } }),
    };
    const target = render();
    await settle();
    const start = target.querySelector("[data-testid=party-start]")!;
    expect(start.closest("[hidden]")).toBeNull();
    click(start);
    await settle();
    const order = calls.map((c) => c.command).filter((c) => c === "set_network_share" || c === "party_start");
    expect(order[0]).toBe("set_network_share");
    expect(order).toContain("party_start");
  });

  it("forwards all pasted device addresses in order with the link's certificate fingerprint", async () => {
    const addresses = ["https://192.168.1.9:7878", "https://100.64.0.9:7878"];
    const fingerprint = "SHA256:" + "cd".repeat(32);
    standard({
      create_share_invite: () => ({ role: "owner", code: "87654321", display: "8765 4321", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true }),
      remote_parse_pairing: () => ({ addresses, code: "12345678", fingerprint }),
      start_device_sync: () => ({ peer: "paired", name: "Laptop", tier: "manage" }),
    });
    const target = render();
    await settle();
    click(target.querySelector("[data-testid=add-device]"));
    await settle();
    const input = document.querySelector<HTMLInputElement>("[data-testid=paste-link] input")!;
    input.value = "burrata://pair?" + new URLSearchParams([["address", addresses[0]], ["address", addresses[1]], ["code", "12345678"], ["fp", fingerprint]]);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    click([...document.querySelectorAll("button")].find((b) => b.textContent === "Connect")!);
    await settle();
    expect(calls.filter((c) => c.command === "start_device_sync").map((c) => c.args)).toEqual([
      { action: "pairPeer", addresses, code: "12345678", fingerprint },
    ]);
    expect(calls.some((c) => c.command === "remote_probe_fingerprint" || c.command === "remote_pair")).toBe(false);
    expect(input.value).toBe("");
  });

  it("linked servers sit in the same list and the Add panel shows a paste-a-link field directly, with a role choice", async () => {
    standard({
      create_share_invite: () => ({ role: "owner", code: "12345678", display: "1234 5678", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://x", link: "https://x/#pair=1", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: null }),
      remote_parse_pairing: () => ({ addresses: ["https://100.64.0.9:7878"], code: "12345678", fingerprint: "SHA256:CD" }),
      remote_pair: () => ({ paired: true, enabled: false }),
    });
    const target = render();
    await settle();
    expect(menuItem(rowOf(target, "Studio"), "Manage")).not.toBeNull();
    click(target.querySelector("[data-testid=add-device]"));
    await settle();
    const paste = document.querySelector("[data-testid=paste-link]")!;
    expect(paste).not.toBeNull();
    expect(paste.closest("details")).toBeNull();
    await pickChoice(document.querySelector<HTMLButtonElement>("[aria-label^='Add it as']")!, "A remote library", settle);
    const input = paste.querySelector("input")!;
    input.value = "https://100.64.0.9:7878/#pair=12345678&fp=SHA256:CD";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    click([...document.querySelectorAll("button")].find((b) => b.textContent === "Connect")!);
    await settle();
    expect(calls.find((c) => c.command === "remote_pair")!.args).toEqual({ addresses: ["https://100.64.0.9:7878"], code: "12345678", fingerprint: "SHA256:CD" });
  });

  it("changes only an outgoing sync network and restores the saved selection on failure", async () => {
    let selected = "auto";
    standard({
      get_device_sync_status: () => ({ ...syncStatus, peers: [
        { ...syncStatus.peers[0], role: "initiator", syncNetwork: selected },
        { peerId: "p2", role: "responder", name: "Phone", state: "active", categories: [], syncNetwork: null },
      ] }),
      start_device_sync: (args) => {
        if (args?.network === "localNetwork") throw new Error("Could not save this choice.");
        selected = String(args?.network);
      },
    });
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Phone"), "Manage"));
    await settle();
    expect(target.querySelector("[data-testid=sync-network]")).toBeNull();
    click(menuItem(rowOf(target, "Studio server"), "Manage"));
    await settle();
    const select = () => target.querySelector<HTMLButtonElement>("[data-testid=sync-network] button")!;
    expect(select().textContent).toContain("Automatic");
    for (const choice of ["tailscale", "localNetwork"]) {
      await pickChoice(select(), choice === "tailscale" ? "Tailscale only" : "Local network only", settle);
      expect(select().textContent).toContain("Tailscale only");
    }
    expect(calls.filter((c) => c.command === "start_device_sync").map((c) => c.args)).toEqual([
      { action: "setNetwork", peer: "p1", network: "tailscale" },
      { action: "setNetwork", peer: "p1", network: "localNetwork" },
    ]);
    expect(text(target)).toContain("Could not save this choice.");
  });

  it("a paused sync device explains why and Turn on visibility starts sharing", async () => {
    let on = false;
    handlers = {
      get_network_share: () => (on ? { ...base, clients: [] } : { running: false, enabled: false, acknowledged: true }),
      get_device_sync_status: () => ({ peers: [{ peerId: "p1", name: "Android phone", state: on ? "active" : "paused", role: "responder", categories: ["library"], blockedReason: on ? null : "This computer isn't visible on your network, so the other device can't reach it", blockedFix: on ? null : "turnOnSharing", lastAttemptAt: "2026-12-13T09:14:00" }], incoming: [], outgoing: [] }),
      get_party: () => ({ active: false, settings: {} }),
      set_network_share: () => { on = true; return { ...base, clients: [] }; },
    };
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Android phone"), "Manage"));
    await settle();
    expect(target.querySelector<HTMLInputElement>("[data-testid=device-sync]")!.checked).toBe(true);
    expect(text(target.querySelector("[data-testid=device-blocked]"))).toContain("isn't visible on your network");
    expect(text(target.querySelector("[data-testid=device-status]"))).toBe("Remote · Sync on");
    click(target.querySelector("[data-testid=device-fix]"));
    await settle();
    expect(calls.find((c) => c.command === "set_network_share")!.args).toMatchObject({ enabled: true });
    expect(target.querySelector("[data-testid=device-blocked]")).toBeNull();
  });

  it("devices that sync together are one group, apart from devices that are only paired", async () => {
    standard({
      get_device_sync_status: () => ({ peers: [
        { peerId: "p1", name: "Studio server", state: "active", categories: ["library"], hub: true, lastSyncAt: "2026-12-13T09:14:00" },
        { peerId: "p2", name: "Android phone", state: "paused", role: "responder", categories: ["library"], blockedReason: "This computer isn't visible on your network, so the other device can't reach it", blockedFix: "turnOnSharing" },
      ], incoming: [], outgoing: [] }),
    });
    const target = render();
    await settle();
    const group = target.querySelector("[data-testid=sync-group]")!;
    const names = (el: Element) => [...el.querySelectorAll(".devices-name")].map((n) => n.textContent);
    expect(group.querySelector("h4")!.textContent).toBe("Syncing together");
    expect(names(group)).toEqual(["Phone", "Studio server", "Android phone"]);
    expect(group.querySelector("[data-testid=device-hub]")).toBeNull();
    expect(target.textContent).not.toContain("Sync through");
    click(menuItem(rowOf(target, "Studio server"), "Manage"));
    await settle();
    expect(group.querySelector("[data-testid=device-last-sync]")).not.toBeNull();
    click(menuItem(rowOf(target, "Android phone"), "Manage"));
    await settle();
    expect(group.querySelector("[data-testid=device-blocked]")!.textContent).toContain("isn't visible");
    const apart = target.querySelector("[data-testid=paired-only]")!;
    expect(names(apart)).toEqual(["Tablet", "Studio"]);
    expect(group.contains(apart)).toBe(false);
  });

  it("shows how many note conflicts were resolved, with details", async () => {
    standard({
      get_device_sync_status: () => ({ peers: [{ peerId: "p1", name: "Studio server", state: "active", categories: ["library"], lastSyncAt: "2026-12-13T09:14:00" }], incoming: [], outgoing: [],
        conflictLog: { total: 2, items: [{ at: "2026-12-13T09:20:00Z", kind: "note", label: "Fedorova", otherDevice: "Android phone", keptBoth: true }] } }),
    });
    const target = render();
    await settle();
    const box = target.querySelector("[data-testid=sync-conflicts]")!;
    expect(box.querySelector("summary")!.textContent).toBe("2 conflicts resolved");
    expect(box.textContent).toContain("kept the text from Android phone");
    expect(box.textContent).toContain("Saved sync versions");
  });

  it("turning sync on moves a device into the group and off moves it out", async () => {
    let tabletSync = false;
    standard({
      get_network_share: () => ({ ...base, clients: [phone, { ...tablet, tier: "control", syncAllowed: tabletSync }] }),
      set_device_sync_access: (args) => { tabletSync = Boolean(args?.allowed); return {}; },
    });
    const target = render();
    await settle();
    const inGroupNames = () => [...target.querySelectorAll("[data-testid=sync-group] .devices-name")].map((n) => n.textContent);
    expect(inGroupNames()).not.toContain("Tablet");
    click(menuItem(rowOf(target, "Tablet"), "Manage"));
    await settle();
    click(menuItem(rowOf(target, "Tablet"), "Sync").querySelector("input"));
    await settle();
    await new Promise((r) => setTimeout(r, 3100));
    await settle();
    expect(inGroupNames()).toContain("Tablet");
  });

  it("Add a device offers servers of the same Tailscale account with no code, by click or by typed name, then offers downloads and library", async () => {
    standard({
      list_tailnet_servers: () => ({ servers: [{ name: "junco", address: "https://junco.t.ts.net:8787" }] }),
      link_server: () => ({ peer: "x", name: "junco", kind: "device" }),
      create_share_invite: () => ({ role: "owner", code: "12345678", display: "1234 5678", expiresInSeconds: 300, expiresAt: Math.floor(Date.now() / 1000) + 300, singleUse: true, url: "https://x", link: "https://x/#pair=1", appLink: null, fingerprint: "SHA256:AB", qrSvg: "<svg></svg>", appQrSvg: null }),
    });
    const target = render();
    await settle();
    click(target.querySelector("[data-testid=add-device]"));
    await settle();
    const found = document.querySelector("[data-testid=tailnet-servers]")!;
    expect(found.textContent).toContain("Found on Tailscale");
    click([...found.querySelectorAll("button")].find((b) => b.textContent === "Add")!);
    await settle();
    expect(calls.find((c) => c.command === "link_server")!.args).toMatchObject({ kind: "device", tailnet: "junco" });
    const offer = document.querySelector("[data-testid=also-use]")!;
    expect(offer.textContent).toContain("Also use it for");
    click([...offer.querySelectorAll("button")].find((b) => b.textContent === "Downloads")!);
    await settle();
    expect(calls.filter((c) => c.command === "link_server").slice(-1)[0].args).toMatchObject({ kind: "downloads", tailnet: "junco" });
    const input = document.querySelector<HTMLInputElement>("[aria-label='Tailscale name']")!;
    input.value = "studio";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    click([...document.querySelectorAll("[data-testid=tailnet-name] button")].find((b) => b.textContent === "Add")!);
    await settle();
    expect(calls.filter((c) => c.command === "link_server").slice(-1)[0].args).toMatchObject({ kind: "device", tailnet: "studio" });
  });

  const access = (deviceType: string, summary: string, extra: Record<string, unknown> = {}) => ({
    deviceType,
    summary,
    permissions: { library: { mode: "all" }, editPlaylists: { mode: "none" }, playback: "full", ...extra },
    available: { library: true, playback: true, downloads: true, syncLibrary: deviceType !== "browser", syncConnections: deviceType !== "browser", settings: true, connections: true, delete: true },
  });

  it("keeps a paired offline link on after partial failure and retries only the remaining link", async () => {
    let granted = true;
    let attempts = 0;
    standard({
      get_network_share: () => ({ ...base, clients: [{ ...phone, syncAllowed: granted,
        access: access("app", "Library", { syncLibrary: false, syncConnections: granted }) }] }),
      get_device_sync_status: () => ({ peers: [{ peerId: "p1", name: phone.name, categories: ["library"],
        state: attempts >= 2 ? "stopped" : "offline", canResume: attempts >= 2 }], incoming: [], outgoing: [] }),
      update_paired_device: () => { granted = false; return {}; },
      stop_device_sync: () => { if (++attempts === 1) throw new Error("unavailable"); return {}; },
    });
    const target = render();
    await settle();
    const row = () => rowOf(target, phone.name);
    const toggle = () => row().querySelector<HTMLInputElement>("[data-testid=device-sync]")!;
    click(menuItem(row(), "Manage"));
    await settle();
    expect(toggle().checked).toBe(true);
    click(toggle());
    await settle();
    expect(text(row().querySelector("[data-testid=sync-scope]"))).toBe("Sync on");
    expect(toggle().checked).toBe(true);
    expect(row().querySelector("[role=alert]")?.textContent).toContain("try again");
    click(toggle());
    await settle();
    expect(text(row().querySelector("[data-testid=sync-scope]"))).toBe("Sync off");
    expect(calls.filter(c => c.command === "update_paired_device")).toHaveLength(1);
    expect(calls.filter(c => c.command === "stop_device_sync").map(c => c.args)).toEqual([{ peer: "p1" }, { peer: "p1" }]);
  });

  it("reconnects a stopped link from its switch without granting new permissions", async () => {
    let attempts = 0;
    standard({
      get_network_share: () => ({ ...base, clients: [] }),
      get_device_sync_status: () => ({ peers: [{ peerId: "p1", name: "Kitchen", state: attempts >= 2 ? "active" : "stopped",
        categories: ["library"], canResume: attempts < 2, canLinkAgain: attempts < 2 }], incoming: [], outgoing: [] }),
      start_device_sync: () => ({ peers: [{ peerId: "p1", ok: ++attempts === 2 }] }),
    });
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Kitchen"), "Manage"));
    await settle();
    const toggle = () => target.querySelector<HTMLInputElement>("[data-testid=device-sync]")!;
    expect(toggle().checked).toBe(false);
    expect(target.textContent).not.toContain("Resume");
    click(toggle());
    await settle();
    expect(toggle().checked).toBe(false);
    expect(target.querySelector("[data-testid=device-link-again]")).not.toBeNull();
    click(toggle());
    await settle();
    expect(target.querySelector("[data-testid=device-status]")?.textContent).toBe("Remote · Sync on");
    expect(calls.filter(c => c.command === "start_device_sync").map(c => c.args)).toEqual([
      { action: "syncNow", peer: "p1" }, { action: "syncNow", peer: "p1" },
    ]);
    expect(calls.some(c => c.command === "update_paired_device")).toBe(false);
  });

  it("turns library sync on without granting sign-ins and revokes both sync permissions on Off", async () => {
    let enabled = false;
    standard({
      get_network_share: () => ({ ...base, clients: [{ ...phone, syncAllowed: enabled,
        access: access("app", "Library", { syncLibrary: enabled, syncConnections: false }) }] }),
      update_paired_device: () => { enabled = !enabled; return {}; },
    });
    const target = render();
    await settle();
    for (const expected of [{ syncLibrary: true }, { syncLibrary: false, syncConnections: false }]) {
      const row = rowOf(target, "Phone");
      expect(text(row.querySelector("[data-testid=sync-scope]"))).toBe(enabled ? "Sync on · Library" : "Sync off");
      if (!row.querySelector("[data-testid=device-sync]")) click(menuItem(row, "Manage"));
      await settle();
      click(row.querySelector("[data-testid=device-sync]"));
      await settle();
      expect(calls.filter(c => c.command === "update_paired_device").slice(-1)[0]?.args).toEqual({
        deviceId: "1", access: { permissions: expected },
      });
    }
  });

  it("shows editable device levels and preserves a legacy value until the owner changes it", async () => {
    const client = {
      id: "7", name: "Pixel", tier: "manage", guest: false, lastUsedAt: 1, connected: true,
      access: access("app", "Library", {
        library: { mode: "selected", playlists: ["pl1"] }, playback: "queue",
      }),
    };
    standard({ get_network_share: () => ({ ...base, clients: [client] }) });
    const target = render();
    await settle();
    const row = rowOf(target, "Pixel");
    click(menuItem(row, "Manage"));
    await settle();
    const permissions = row.querySelector<HTMLDetailsElement>("details")!;
    expect(permissions.open).toBe(false);
    permissions.open = true;
    await settle();
    const [browse, edit, playback] = row.querySelectorAll<HTMLSelectElement>("[data-testid=device-access] select");
    expect([...browse.options].map(({ value, disabled }) => [value, disabled])).toEqual([
      ["selected", true], ["none", false], ["all", false],
    ]);
    expect(browse.value).toBe("selected");
    expect(edit.value).toBe("none");
    expect(playback.value).toBe("queue");
    expect(playback.selectedOptions[0].disabled).toBe(true);
    expect(row.querySelector("[data-testid=device-access]")?.textContent).not.toMatch(/Share playlists|Download to this device/);
    expect(calls.some((c) => c.command === "update_paired_device")).toBe(false);
    browse.value = "none";
    browse.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(calls.filter((c) => c.command === "update_paired_device").slice(-1)[0].args).toEqual({
      deviceId: "7", access: { permissions: { library: { mode: "none", playlists: [] } } },
    });
  });

  it.each([
    ["Sync library, history and settings", "syncLibrary"],
    ["Sync saved sign-ins and keys", "syncConnections"],
  ])("changes only the selected sync switch — %s", async (label, key) => {
    const client = { id: "7", name: "Pixel", tier: "manage", guest: false, lastUsedAt: 1, connected: true,
      access: access("app", "Allow all except deletion", { syncLibrary: true, syncConnections: true }) };
    standard({ get_network_share: () => ({ ...base, clients: [client] }) });
    const target = render();
    await settle();
    click(menuItem(rowOf(target, "Pixel"), "Manage"));
    await settle();
    const row = rowOf(target, "Pixel");
    const control = [...row.querySelectorAll("label")].find(item => item.textContent?.includes(label))!.querySelector("input")!;
    expect(control.checked).toBe(true);
    click(control);
    await settle();
    expect(calls.filter(c => c.command === "update_paired_device").slice(-1)[0]?.args).toEqual({
      deviceId: "7", access: { permissions: { [key]: false } },
    });
  });

  it("a device shows its switches summary, not a level, and the menu has grouped switches only for what its kind can hold", async () => {
    const app = { id: "7", name: "Pixel", tier: "manage", guest: false, lastUsedAt: 1, connected: true, access: access("app", "Allow all except deletion") };
    const browser = { id: "8", name: "Firefox on Android", tier: "manage", guest: false, lastUsedAt: 1, connected: true, access: access("browser", "Library · Playback") };
    standard({ get_network_share: () => ({ ...base, clients: [app, browser] }) });
    const target = render();
    await settle();
    expect(text(rowOf(target, "Pixel").querySelector("[data-testid=device-status]"))).toBe("Allow all except deletion");
    expect(text(rowOf(target, "Firefox on Android").querySelector("[data-testid=device-status]"))).toBe("Library · Playback");
    expect(target.textContent).not.toMatch(/\b(read|control|manage|admin) tier\b/i);
    click(menuItem(rowOf(target, "Pixel"), "Manage"));
    await settle();
    const groups = [...rowOf(target, "Pixel").querySelectorAll("fieldset legend")].map((l) => l.textContent);
    expect(groups).toEqual(["Library", "Playback", "Sync", "Downloads", "Settings and connections", "Deleting"]);
    expect(rowOf(target, "Pixel").textContent).toContain("Allowing all includes saved sign-ins and keys.");
    // A web browser has no Sync group, only a line saying so; the switches write the shared permissions.
    click(menuItem(rowOf(target, "Firefox on Android"), "Manage"));
    await settle();
    const browserRow = rowOf(target, "Firefox on Android");
    browserRow.querySelector<HTMLDetailsElement>("details")!.open = true;
    expect([...browserRow.querySelectorAll("fieldset legend")].map((l) => l.textContent)).not.toContain("Sync");
    expect(browserRow.querySelector("[data-testid=access-no-sync]")).not.toBeNull();
    expect(browserRow.textContent).not.toContain("Allowing all includes saved sign-ins and keys.");
    click([...browserRow.querySelectorAll("label")].find((l) => l.textContent?.includes("Allow deleting files and library items"))!.querySelector("input"));
    await settle();
    expect(calls.filter((c) => c.command === "update_paired_device").slice(-1)[0].args).toEqual({ deviceId: "8", access: { permissions: { delete: true } } });
    click(browserRow.querySelector("[data-testid=access-full]"));
    await settle();
    expect(calls.filter((c) => c.command === "update_paired_device").slice(-1)[0].args).toEqual({ deviceId: "8", access: { preset: "full" } });
  });
});
