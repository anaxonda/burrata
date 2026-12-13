// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { TauriTransport } from "./transport";
import { SHARED_ONLY_TOOLS } from "./shared-tools";

describe("TauriTransport shared tools", () => {
  afterEach(() => { delete (window as unknown as { __TAURI__?: unknown }).__TAURI__; });

  it("sends a registry tool without its own Tauri command through call_shared_tool", async () => {
    const invoke = vi.fn(async () => ({ ok: true }));
    (window as unknown as { __TAURI__: unknown }).__TAURI__ = { core: { invoke } };
    expect(SHARED_ONLY_TOOLS.has("update_paired_device")).toBe(true);
    await new TauriTransport().call("update_paired_device", { deviceId: "d", name: "Phone" });
    expect(invoke).toHaveBeenCalledWith("call_shared_tool", { name: "update_paired_device", arguments: { deviceId: "d", name: "Phone" } });
  });

  it("keeps real Tauri commands as direct invokes", async () => {
    const invoke = vi.fn(async () => ({}));
    (window as unknown as { __TAURI__: unknown }).__TAURI__ = { core: { invoke } };
    expect(SHARED_ONLY_TOOLS.has("get_network_share")).toBe(false);
    await new TauriTransport().call("get_network_share", {});
    expect(invoke).toHaveBeenCalledWith("get_network_share", {});
  });
});
