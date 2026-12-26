// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { SHARING_RETRY_MS } from "./http-transport";
import { webDevice } from "./web-device.svelte";

function transport(me: unknown) {
  const handlers = new Map<string, () => void>();
  return {
    handlers,
    http: {
      callTool: vi.fn(async () => me),
      probeSession: vi.fn(async (): Promise<unknown> => null),
      listenServer: vi.fn(async (name: string, handler: () => void) => { handlers.set(name, handler); return () => handlers.delete(name); }),
      setGuestPermissions: vi.fn(),
      setGuestCollections: vi.fn(),
    },
  };
}
const player = { deviceId: "d", otherSession: async () => null, disconnect: () => {} };
const settle = () => new Promise(resolve => setTimeout(resolve, 10));

it("refreshes on guest-permissions-changed and shows the ended notice on guest-access-ended", async () => {
  const { http, handlers } = transport({ kind: "guest", permissions: { library: { mode: "none" }, searchOnline: true, playback: "none", browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: false, downloadOnServer: false } });
  webDevice.attach(player as never, http as never, true);
  await settle();
  const calls = http.callTool.mock.calls.length;
  handlers.get("guest-permissions-changed")!();
  await settle();
  expect(http.callTool.mock.calls.length).toBeGreaterThan(calls);
  expect(webDevice.allowed.search).toBe(true);
  handlers.get("guest-access-ended")!();
  await settle();
  expect(webDevice.ended).toBe("Your guest access has ended.");
  webDevice.detach();
});

it("shows the ended notice when permissions report an expired guest", async () => {
  const { http } = transport({ kind: "guest", expiresAt: 1, permissions: null });
  webDevice.ended = "";
  webDevice.attach(player as never, http as never, true);
  await settle();
  expect(webDevice.ended).toBe("Your guest access has ended.");
  expect(webDevice.allowed.search).toBe(false);
  webDevice.detach();
});

it("keeps what the guest has while sharing is closed, and comes back when it opens", async () => {
  const me = { kind: "guest", permissions: { library: { mode: "none" }, searchOnline: true, playback: "none", browserPlaylists: true, savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: false, downloadOnServer: false } };
  const { http } = transport(me);
  webDevice.ended = "";
  webDevice.attach(player as never, http as never, true);
  await settle();
  http.setGuestCollections.mockClear();
  http.callTool.mockRejectedValue(new Error("Sharing is closed right now"));
  window.dispatchEvent(new Event("burrata:guest-sharing-closed"));
  await webDevice.refreshGuestPermissions();
  await webDevice.refreshGuestPermissions();
  expect(webDevice.sharingClosed).toBe(true);
  expect(webDevice.ended).toBe("");
  expect(webDevice.allowed.search).toBe(true);
  expect(http.setGuestCollections).not.toHaveBeenCalled();
  http.callTool.mockResolvedValue(me);
  await webDevice.refreshGuestPermissions();
  expect(webDevice.sharingClosed).toBe(false);
  webDevice.detach();
});

const openGuest = { kind: "guest", permissions: { library: { mode: "none" }, searchOnline: true, playback: "none", browserPlaylists: true, savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: false, downloadOnServer: false } };
const closedError = () => Object.assign(new Error("Sharing is closed right now"), { code: "GUEST_SHARING_CLOSED" });

it("says sharing is closed when the event stream ends for a closed share, and recovers by itself", async () => {
  const { http, handlers } = transport(openGuest);
  webDevice.ended = "";
  webDevice.attach(player as never, http as never, true);
  await settle();
  vi.useFakeTimers();
  http.probeSession.mockRejectedValue(closedError());
  http.callTool.mockRejectedValue(closedError());
  handlers.get("guest-access-ended")!();
  await vi.advanceTimersByTimeAsync(0);
  expect(webDevice.sharingClosed).toBe(true);
  expect(webDevice.ended).toBe("");
  http.callTool.mockResolvedValue(openGuest);
  await vi.advanceTimersByTimeAsync(SHARING_RETRY_MS);
  expect(webDevice.sharingClosed).toBe(false);
  expect(webDevice.ended).toBe("");
  expect(webDevice.allowed.search).toBe(true);
  webDevice.detach();
  vi.useRealTimers();
});

it("waits out a restarting server, then reports closed, or ended for a removed guest", async () => {
  for (const after of ["closed", "removed"]) {
    const { http, handlers } = transport(openGuest);
    webDevice.ended = "";
    webDevice.attach(player as never, http as never, true);
    await settle();
    vi.useFakeTimers();
    http.probeSession.mockRejectedValueOnce(new TypeError("Failed to fetch"));
    if (after === "closed") http.probeSession.mockRejectedValueOnce(closedError());
    handlers.get("guest-access-ended")!();
    await vi.advanceTimersByTimeAsync(0);
    expect([webDevice.ended, webDevice.sharingClosed]).toEqual(["", false]);
    await vi.advanceTimersByTimeAsync(SHARING_RETRY_MS);
    expect(webDevice.sharingClosed).toBe(after === "closed");
    expect(webDevice.ended).toBe(after === "closed" ? "" : "Your guest access has ended.");
    webDevice.detach();
    vi.useRealTimers();
  }
});

it("does not end a guest whose session still answers", async () => {
  const { http, handlers } = transport(openGuest);
  webDevice.ended = "";
  http.probeSession.mockResolvedValue({ role: "guest" });
  webDevice.attach(player as never, http as never, true);
  await settle();
  handlers.get("guest-access-ended")!();
  await settle();
  expect([webDevice.ended, webDevice.sharingClosed]).toEqual(["", false]);
  webDevice.detach();
});

it("reads a visible guest's permissions once every 15 seconds, on one schedule", async () => {
  vi.useFakeTimers();
  try {
    const me = { kind: "guest", permissions: null };
    const { http } = transport(me);
    webDevice.ended = "";
    webDevice.attach(player as never, http as never, true);
    await vi.advanceTimersByTimeAsync(0);
    http.callTool.mockClear();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(http.callTool).toHaveBeenCalledTimes(4);
    // Withdrawn access is gone after two unanswered reads, as before.
    http.callTool.mockRejectedValue(new Error("no"));
    await vi.advanceTimersByTimeAsync(30_000);
    expect(webDevice.me).toBeNull();
    expect(http.setGuestPermissions).toHaveBeenLastCalledWith(null);
  } finally {
    webDevice.detach();
    vi.useRealTimers();
  }
});
