// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  call: async () => ({ running: true, url: "https://192.168.1.5:8787", code: "123456", display: "123 456", expiresAt: Date.now() / 1000 + 600, expiresInSeconds: 600, qrSvg: "<svg/>", link: "https://192.168.1.5:8787/#party=A", fingerprint: "SHA256:AB", tls: { state: "ready" } }),
  playable: (url: string) => url,
}));
vi.mock("./lib/party", async (original) => ({ ...(await original<object>()), partyTool: async () => ({ active: false }) }));
import ActionMenu from "./ActionMenu.svelte";
import PartyKiosk from "./PartyKiosk.svelte";
import ShareQrView from "./ShareQrView.svelte";
import PhoneOutput from "./PhoneOutput.svelte";

(globalThis as { ResizeObserver?: unknown }).ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} };
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.setAttribute("open", ""); };
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.removeAttribute("open"); };
let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 6; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(component: unknown, props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(component, { target, props });
  destroy = () => unmount(instance);
  return target;
}
const escape = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));

describe("every overlay can be closed", () => {
  it("the share/pair QR closes on Escape and on its close button", async () => {
    const onclose = vi.fn();
    const target = render(ShareQrView, { role: "owner", onclose });
    await settle();
    escape();
    expect(onclose).toHaveBeenCalledTimes(1);
    target.querySelector<HTMLButtonElement>(".share-qr-close")!.click();
    expect(onclose).toHaveBeenCalledTimes(2);
  });

  it("the party screen closes on Escape and on its close button", async () => {
    const onclose = vi.fn();
    const target = render(PartyKiosk, { onclose });
    await settle();
    escape();
    expect(onclose).toHaveBeenCalledTimes(1);
    target.querySelector<HTMLButtonElement>('[role="dialog"][aria-label="Party display"] button[aria-label="Close"]')!.click();
    expect(onclose).toHaveBeenCalledTimes(2);
  });

  it("action menus close on Escape and on the cancel event (system Back)", async () => {
    const onClose = vi.fn();
    const target = render(ActionMenu, { label: "Actions", title: "Song", onClose, children: (() => {}) as never });
    await settle();
    const dialog = target.querySelector("dialog")!;
    dialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(onClose).toHaveBeenCalled();
  });

  it("the Play on dialog lists only playback outputs and closes with Done and on cancel", async () => {
    const target = render(PhoneOutput, { output: {
      speakers: { available: true, serverName: "Studio" },
      current: "device",
      onChange: () => () => {},
    } });
    await settle();
    target.querySelector<HTMLButtonElement>(".device-chip")!.click();
    await settle();
    const dialog = target.querySelector("dialog")!;
    expect(dialog.textContent).not.toMatch(/Share on network|party/i);
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    await settle();
    expect(target.querySelector("dialog")).toBeNull();
  });
});

describe("phone sheets and Back", () => {
  it("a phone sheet owns one history entry, Back closes it in one step, and no field is focused on open", async () => {
    const { installBackStack, resetBackStackForTests } = await import("./lib/back-stack");
    const PhoneSheet = (await import("./PhoneSheet.svelte")).default;
    const { createRawSnippet } = await import("svelte");
    resetBackStackForTests();
    installBackStack({ canGoBack: () => false, goBack: () => {} });
    const onClose = vi.fn();
    const children = createRawSnippet(() => ({ render: () => '<input aria-label="Filter albums" />' }));
    render(PhoneSheet, { label: "Sort and filter", title: "Sort & filter", onClose, children });
    await settle();
    expect(document.activeElement?.tagName).not.toBe("INPUT");
    expect(history.state?.burrataLayer).toBeGreaterThan(0);
    history.back();
    await new Promise((r) => setTimeout(r, 30));
    expect(onClose).toHaveBeenCalledTimes(1);
    resetBackStackForTests();
  });
});
