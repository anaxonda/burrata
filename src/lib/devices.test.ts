import { describe, expect, it } from "vitest";
import { buildDeviceRows } from "./devices";
import type { ShareClient } from "./network-share";
import type { DeviceSyncStatus } from "./device-sync";

const client = (patch: Partial<ShareClient>): ShareClient => ({ id: "c1", name: "Phone", tier: "control", guest: false, lastUsedAt: null, connected: true, ...patch });
const sync = (peers: DeviceSyncStatus["peers"]): DeviceSyncStatus => ({ peers, incoming: [], outgoing: [] });

describe("buildDeviceRows", () => {
  it("merges a paired device and its sync link into one row", () => {
    const rows = buildDeviceRows([client({ syncAllowed: true })], sync([{ peerId: "p1", name: "phone", state: "active", categories: ["library"] }]));
    expect(rows).toHaveLength(1);
    expect(rows[0].status).toBe("Sync on · Can play music here");
    expect(rows[0].controlSwitchable && rows[0].syncSwitchable).toBe(true);
  });

  it("keeps the sync link with the renamed pairing even if another device has its old name", () => {
    const rows = buildDeviceRows([client({ id: "c2" }), client({ name: "Kitchen" })], sync([
      { peerId: "p1", pairedDeviceId: "c1", name: "Phone", state: "paused", categories: ["library"], blockedReason: "Waiting for Phone to connect" },
    ]));
    expect(rows.map((row) => [row.name, row.peer?.peerId])).toEqual([["Phone", undefined], ["Kitchen", "p1"]]);
    expect(rows[1].blocked?.waiting).toBe("Waiting for Kitchen to connect");
  });

  it("does not attach an outbound or differently paired link by display name", () => {
    const rows = buildDeviceRows([client({})], sync([
      { peerId: "p1", pairedDeviceId: null, name: "Phone", state: "active", categories: [] },
      { peerId: "p2", pairedDeviceId: "c2", name: "Phone", state: "active", categories: [] },
    ]));
    expect(rows.map((row) => row.key)).toEqual(["client:c1", "peer:p1", "peer:p2"]);
    expect(rows[0].syncing).toBe(false);
  });

  it("keeps sync enabled while offline and reports connectivity separately", () => {
    const rows = buildDeviceRows([], sync([
      { peerId: "p1", name: "Server", state: "active", categories: ["library"], hub: true },
      { peerId: "p2", name: "Tablet", state: "offline", categories: ["library"] },
    ]));
    expect(rows.map((row) => row.status)).toEqual(["Remote · Sync on", "Remote · Sync on"]);
    expect(rows[1].offline).toBe(true);
  });

  it("shows a read-only paired device that is not syncing as Paired, and never lists guests", () => {
    const rows = buildDeviceRows([client({ tier: "read", connected: false }), client({ id: "g", name: "guest-1", guest: true })], null);
    expect(rows.map((row) => [row.name, row.status, row.control])).toEqual([["Phone", "Paired", false]]);
  });

  it("never lists the app's own embedded WebView session as a paired device", () => {
    const rows = buildDeviceRows([client({ id: "e", name: "embedded-app:d55293", tier: "manage" }), client({ id: "p", name: "Phone" })], null);
    expect(rows.map((row) => row.name)).toEqual(["Phone"]);
  });

  it("only read-only and control devices can be switched", () => {
    const [manage, downloads] = buildDeviceRows([client({ id: "m", name: "M", tier: "manage" }), client({ id: "d", name: "D", tier: "downloads" })], null);
    expect(manage.controlSwitchable).toBe(false);
    expect(manage.control).toBe(true);
    expect(downloads.syncSwitchable).toBe(false);
  });

  it("a paused link says why, when it was last seen, and offers the one-tap fix", () => {
    const rows = buildDeviceRows([], sync([{ peerId: "p1", name: "Android phone", state: "paused", categories: ["library"], role: "responder", lastAttemptAt: "2026-12-13T09:14:00", blockedReason: "This computer isn't visible on your network, so the other device can't reach it", blockedFix: "turnOnSharing" }]));
    expect(rows[0].status).toBe("Remote · Sync on");
    expect(rows[0].syncing).toBe(true);
    expect(rows[0].blocked?.fix).toBe("turnOnSharing");
    expect(rows[0].blocked?.waiting).toMatch(/^Waiting for Android phone to connect · last seen /);
  });
});

describe("a stopped link's reason", () => {
  it("is carried on the row's peer and offers resume only when this device holds the link", async () => {
    const { peerLine } = await import("./device-sync");
    const peer = { peerId: "p", name: "Burrata desktop", state: "stopped", categories: [], role: "initiator", blockedReason: "Stopped: Burrata desktop stopped syncing with this device", canResume: true };
    expect(peerLine(peer)).toContain("Burrata desktop stopped syncing");
    const rows = buildDeviceRows([], { peers: [peer], incoming: [], outgoing: [] });
    expect(rows[0].peer?.canResume).toBe(true);
    expect(rows[0].syncing).toBe(false);
  });
});

describe("sync progress and hub membership lines", () => {
  it("shows how much is left during a first sync", async () => {
    const { peerLine } = await import("./device-sync");
    const peer = { peerId: "p", name: "Junco", state: "active", categories: [], syncing: { received: 1200, sent: 300, rounds: 4, toSend: 8100, active: true } };
    expect(peerLine(peer)).toBe("Syncing: 1,200 received, 300 sent · 8,100 still to send");
  });
  it("shows a device reachable through the hub instead of a dead link", async () => {
    const { peerLine } = await import("./device-sync");
    const peer = { peerId: "p", name: "Desktop", state: "via-hub", categories: [], viaHubs: ["Home server"] };
    expect(peerLine(peer)).toContain("Syncs through Home server");
  });

  it("says on the device's line what is not finished or not applied yet", () => {
    const peer = (id: string, more: object = {}) => ({ peerId: id, name: id, state: "active", categories: ["library" as const], role: "initiator", ...more });
    const lines = (status: object) => buildDeviceRows([], { ...sync([]), ...status }).map((row) => row.unfinished);
    expect(lines({ peers: [peer("a")] })).toEqual([undefined]);
    expect(lines({ peers: [peer("a", { incomplete: true })] })).toEqual(["Not everything is synced yet · continues by itself"]);
    expect(lines({ peers: [peer("a", { incomplete: true, syncing: { received: 1200, sent: 5, rounds: 4, active: true } })] })).toEqual(["Still syncing · 1,200 received, 5 sent"]);
    // Told once, even while another peer receives records.
    expect(lines({ unappliedChanges: 3, peers: [peer("a"), peer("b", { hub: true })] })).toEqual([undefined, "3 received changes not applied yet · tries again at every sync"]);
    expect(lines({ unappliedChanges: 3, peers: [peer("a", { syncing: { received: 9, sent: 0, rounds: 1, active: true } }), peer("b", { hub: true })] })).toEqual([undefined, "3 received changes not applied yet · tries again at every sync"]);
    // Another device that is not finished does not hide it.
    expect(lines({ unappliedChanges: 1, peers: [peer("a"), peer("b", { incomplete: true })] })).toEqual(["1 received change not applied yet · tries again at every sync", "Not everything is synced yet · continues by itself"]);
    expect(lines({ unappliedChanges: 1, peers: [peer("a", { incomplete: true })] })).toEqual(["Not everything is synced yet · continues by itself · 1 received change not applied yet · tries again at every sync"]);
    expect(lines({ unappliedChanges: 1, peers: [peer("a")] })).toEqual(["1 received change not applied yet · tries again at every sync"]);
  });
});
