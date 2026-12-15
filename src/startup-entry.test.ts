// @vitest-environment jsdom
import { expect, it, vi } from "vitest";

const boot = vi.hoisted(() => ({
  call: vi.fn(),
  mount: vi.fn(),
  loadApp: vi.fn(),
  moduleGate: undefined as Promise<void> | undefined,
}));

vi.mock("svelte", () => ({ mount: boot.mount }));
vi.mock("./lib/api", () => ({ call: boot.call, desktop: () => true, capabilities: () => ({ tauri: true, fileDialogs: true, fileDrop: true, assetUrls: true, uiBridge: true }) }));
vi.mock("./lib/native-dropdown", () => ({ installNativeDropdowns: vi.fn() }));
vi.mock("./App.svelte", async () => {
  boot.loadApp();
  await boot.moduleGate;
  return { default: () => {} };
});

it("dispatches both restore reads after reset and before loading the desktop App", async () => {
  const deferred = () => {
    let resolve!: (value: unknown) => void;
    const promise = new Promise(resolvePromise => { resolve = resolvePromise; });
    return { promise, resolve };
  };
  const reset = deferred();
  const playback = deferred();
  const preferences = deferred();
  const app = deferred();
  boot.moduleGate = app.promise.then(() => {});
  boot.call.mockImplementation((command: string) => {
    switch (command) {
      case "get_factory_reset_status": return Promise.resolve({ resetId: "reset-request" });
      case "ack_factory_reset": return reset.promise;
      case "get_backup_playback_restore": return playback.promise;
      case "get_backup_frontend_preferences": return preferences.promise;
      default: throw new Error(command);
    }
  });
  document.body.innerHTML = '<div id="app"></div>';
  const resetStorage = {
    "burrata.test.boot": "old setting",
    removeItem(key: string) { Reflect.deleteProperty(this, key); },
  };
  vi.stubGlobal("localStorage", resetStorage);
  vi.stubGlobal("sessionStorage", { removeItem: vi.fn() });
  try {
    await import("./main");
    await vi.waitFor(() => expect(boot.call).toHaveBeenCalledWith("ack_factory_reset", { resetId: "reset-request" }));
    expect(resetStorage).not.toHaveProperty("burrata.test.boot");
    expect(boot.call.mock.calls.map(([command]) => command)).toEqual(["get_factory_reset_status", "ack_factory_reset"]);
    expect(boot.loadApp).not.toHaveBeenCalled();

    reset.resolve(null);
    await vi.waitFor(() => expect(boot.loadApp).toHaveBeenCalledOnce());
    expect(boot.call.mock.calls.map(([command]) => command)).toEqual([
      "get_factory_reset_status", "ack_factory_reset", "get_backup_playback_restore", "get_backup_frontend_preferences",
    ]);
    expect(boot.call.mock.invocationCallOrder[3]).toBeLessThan(boot.loadApp.mock.invocationCallOrder[0]);
    expect(boot.mount).not.toHaveBeenCalled();
    const playbackValue = { paused: true };
    const preferencesValue = { preferences: {} };
    playback.resolve(playbackValue);
    preferences.resolve(preferencesValue);
    app.resolve(null);
    await vi.waitFor(() => expect(boot.mount).toHaveBeenCalledOnce());
    const reads = boot.mount.mock.calls[0][1].props.startupBackupReads;
    await expect(reads.playback).resolves.toBe(playbackValue);
    await expect(reads.preferences).resolves.toBe(preferencesValue);
  } finally {
    reset.resolve(null);
    playback.resolve(null);
    preferences.resolve(null);
    app.resolve(null);
    document.body.innerHTML = "";
    vi.unstubAllGlobals();
  }
});

it("shows a safe retry when browser startup cannot load the Party join screen", async () => {
  boot.mount.mockClear();
  vi.resetModules();
  vi.doMock("./lib/api", () => ({ call: vi.fn(), desktop: () => false, capabilities: () => ({ tauri: false }) }));
  vi.doMock("./lib/http-transport", () => ({
    HttpTransport: class {},
    fetchSession: vi.fn(async () => null),
  }));
  vi.doMock("./lib/transport", () => ({ setTransport: vi.fn() }));
  vi.doMock("./lib/install-app", () => ({ sharedInstallPrompt: vi.fn() }));
  vi.doMock("./lib/party", () => ({ partyCodeFromHash: () => "EXAMPLE1" }));
  vi.doMock("./PairBrowser.svelte", () => { throw new Error("private startup detail"); });
  document.body.innerHTML = '<div id="app"></div>';
  const reload = vi.fn();
  vi.stubGlobal("location", { hash: "#party=EXAMPLE1", reload });
  try {
    await import("./main");
    await vi.waitFor(() => expect(document.querySelector('[data-testid="startup-failure"]')).not.toBeNull());
    const failure = document.querySelector('[data-testid="startup-failure"]')!;
    expect(failure.getAttribute("role")).toBe("alert");
    expect(failure.textContent).toContain("Burrata could not finish opening. Please retry.");
    expect(failure.textContent).not.toContain("private startup detail");
    failure.querySelector("button")!.click();
    expect(reload).toHaveBeenCalledOnce();
    expect(boot.mount).not.toHaveBeenCalled();
  } finally {
    document.body.innerHTML = "";
    vi.unstubAllGlobals();
    vi.doUnmock("./PairBrowser.svelte");
    vi.doUnmock("./lib/party");
    vi.doUnmock("./lib/install-app");
    vi.doUnmock("./lib/transport");
    vi.doUnmock("./lib/http-transport");
    vi.doUnmock("./lib/api");
  }
});
