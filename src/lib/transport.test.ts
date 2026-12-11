import { afterEach, describe, expect, it, vi } from "vitest";
import { TauriTransport, setTransport, transport, type Transport } from "./transport";
import { call, capabilities, desktop, listen, playable } from "./api";

afterEach(() => {
  vi.unstubAllGlobals();
  setTransport(new TauriTransport());
});

describe("TauriTransport", () => {
  it("forwards command name and args unchanged", async () => {
    const invoke = vi.fn().mockResolvedValue({ ok: 1 });
    vi.stubGlobal("window", { __TAURI__: { core: { invoke } } });
    const args = { a: [1, 2], nested: { b: null } };
    expect(await new TauriTransport().call("some_command", args)).toEqual({ ok: 1 });
    expect(invoke).toHaveBeenCalledWith("some_command", args);
    await new TauriTransport().call("no_args");
    expect(invoke).toHaveBeenLastCalledWith("no_args", {});
  });
  it("forwards events and returns the unlisten function", async () => {
    const unlisten = vi.fn();
    const bridge = vi.fn(async () => unlisten);
    vi.stubGlobal("window", { __TAURI__: { event: { listen: bridge } } });
    const handler = vi.fn();
    const stop = await new TauriTransport().listen("import-file-drop", handler);
    expect(bridge).toHaveBeenCalledWith("import-file-drop", handler);
    expect(stop).toBe(unlisten);
  });
  it("reports capabilities from the Tauri global", () => {
    vi.stubGlobal("window", {});
    expect(new TauriTransport().capabilities()).toEqual({
      tauri: false, fileDialogs: false, fileDrop: false, assetUrls: false, uiBridge: false, remoteServer: false,
    });
    vi.stubGlobal("window", { __TAURI__: { core: {} } });
    expect(new TauriTransport().capabilities()).toMatchObject({ tauri: true, fileDialogs: true, fileDrop: false });
    vi.stubGlobal("window", { __TAURI__: { event: { listen: vi.fn() } } });
    expect(new TauriTransport().capabilities().fileDrop).toBe(true);
  });
  it("builds asset URLs for local paths and leaves remote URLs alone", () => {
    const convertFileSrc = vi.fn().mockReturnValue("asset://localhost/x");
    vi.stubGlobal("window", { __TAURI__: { core: { convertFileSrc } } });
    const t = new TauriTransport();
    expect(t.assetUrl("/music/x.png")).toBe("asset://localhost/x");
    expect(convertFileSrc).toHaveBeenCalledWith("/music/x.png");
    for (const u of ["https://a/b", "blob:x", "data:y", "asset://z"]) expect(t.assetUrl(u)).toBe(u);
    expect(convertFileSrc).toHaveBeenCalledTimes(1);
  });
});

describe("api.ts routes through the active transport", () => {
  it("uses a replacement transport", async () => {
    const fake: Transport = {
      call: vi.fn(async () => "r") as Transport["call"],
      listen: vi.fn(async () => () => {}),
      assetUrl: (p) => `http://x/${p}`,
      capabilities: () => ({ tauri: false, fileDialogs: false, fileDrop: false, assetUrls: true, uiBridge: false }),
    };
    setTransport(fake);
    expect(transport()).toBe(fake);
    expect(await call("c", { a: 1 })).toBe("r");
    expect(fake.call).toHaveBeenCalledWith("c", { a: 1 });
    await listen("e", () => {});
    expect(fake.listen).toHaveBeenCalled();
    expect(playable("p")).toBe("http://x/p");
    expect(desktop()).toBe(false);
    expect(capabilities().fileDrop).toBe(false);
  });
});
