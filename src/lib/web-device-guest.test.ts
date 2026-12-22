// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { webDevice } from "./web-device.svelte";

function transport(me: unknown) {
  const handlers = new Map<string, () => void>();
  return {
    handlers,
    http: {
      callTool: vi.fn(async () => me),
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
