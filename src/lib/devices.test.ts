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
    expect(rows[0].status).toBe("Syncing · Can control this");
    expect(rows[0].controlSwitchable && rows[0].syncSwitchable).toBe(true);
  });

  it("lists a sync-only device as Remote and an offline one as Offline", () => {
    const rows = buildDeviceRows([], sync([
      { peerId: "p1", name: "Server", state: "active", categories: ["library"], hub: true },
      { peerId: "p2", name: "Tablet", state: "offline", categories: ["library"] },
    ]));
    expect(rows.map((row) => row.status)).toEqual(["Remote · Syncing", "Remote · Offline"]);
  });

  it("shows a read-only paired device that is not syncing as Paired, and never lists guests", () => {
    const rows = buildDeviceRows([client({ tier: "read", connected: false }), client({ id: "g", name: "guest-1", guest: true })], null);
    expect(rows.map((row) => [row.name, row.status, row.control])).toEqual([["Phone", "Paired", false]]);
  });

  it("only read-only and control devices can be switched", () => {
    const [manage, downloads] = buildDeviceRows([client({ id: "m", name: "M", tier: "manage" }), client({ id: "d", name: "D", tier: "downloads" })], null);
    expect(manage.controlSwitchable).toBe(false);
    expect(manage.control).toBe(true);
    expect(downloads.syncSwitchable).toBe(false);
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
