// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const calls: { command: string; args?: Record<string, unknown> }[] = [];
let discover: (args?: Record<string, unknown>) => unknown = () => { throw new Error("unexpected"); };
vi.mock("./lib/api", () => ({
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    if (command !== "discover_pairing_host") throw new Error(`unexpected ${command}`);
    return discover(args);
  },
}));
import AndroidRemoteConnect from "./AndroidRemoteConnect.svelte";

const g = globalThis as unknown as Record<string, unknown>;
let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; delete g.BurrataAndroid; calls.length = 0; delete g.__burrataQrScanned; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render() {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(AndroidRemoteConnect, { target });
  destroy = () => unmount(instance);
  return target;
}
const FP = "AB".repeat(32);

describe("Android: connect to another Burrata", () => {
  it("scans the QR code first and connects with exactly what it carries", async () => {
    const link = "burrata://pair?address=https%3A%2F%2F10.0.0.2%3A8787&code=12345678&fp=" + FP;
    const connectRemote = vi.fn(() => "");
    g.BurrataAndroid = { connectRemote, scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ text: link }) };
    const target = render();
    target.querySelector<HTMLButtonElement>("[data-testid=scan-qr]")!.click();
    await settle();
    expect(connectRemote).toHaveBeenCalledExactlyOnceWith(link);
  });

  it("pairs as soon as the number is typed: finds the host, then connects through the pinned link", async () => {
    const connectRemote = vi.fn(() => "");
    discover = () => ({ addresses: ["https://192.168.1.5:8787"], fingerprint: FP });
    g.BurrataAndroid = { connectRemote };
    const target = render();
    expect(target.querySelector("[data-testid=scan-qr]")).toBeNull();
    expect(target.querySelector<HTMLDetailsElement>("[data-testid=android-remote-advanced]")!.open).toBe(false);
    const number = target.querySelector<HTMLInputElement>("[data-testid=pair-number]")!;
    number.value = "1234 5678";
    number.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(calls).toEqual([{ command: "discover_pairing_host", args: { code: "12345678" } }]);
    expect(connectRemote).toHaveBeenCalledExactlyOnceWith(`burrata://pair?address=https%3A%2F%2F192.168.1.5%3A8787&code=12345678&fp=${FP}`);
  });

  it("says when nothing on the network shows that number, and keeps the pasted link under Advanced", async () => {
    const connectRemote = vi.fn(() => "");
    discover = () => { throw "No device on this network is showing that code."; };
    g.BurrataAndroid = { connectRemote };
    const target = render();
    const number = target.querySelector<HTMLInputElement>("[data-testid=pair-number]")!;
    number.value = "00000000";
    number.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.querySelector("[role=alert]")!.textContent).toContain("No device on this network");
    expect(connectRemote).not.toHaveBeenCalled();
    const advanced = target.querySelector<HTMLDetailsElement>("[data-testid=android-remote-advanced]")!;
    const field = advanced.querySelector<HTMLInputElement>('input[aria-label="Pairing link"]')!;
    field.value = "https://h:8787/#pair=ABCD2345";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    advanced.querySelector<HTMLButtonElement>("button[type=submit]")!.click();
    await settle();
    expect(connectRemote).toHaveBeenCalledExactlyOnceWith("https://h:8787/#pair=ABCD2345");
  });
});
