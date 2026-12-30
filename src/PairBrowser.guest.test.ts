import ownerManifest from "../public/manifest.webmanifest?raw";
import guestManifest from "../public/manifest-guest.webmanifest?raw";
// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const session = { role: "guest", party: false, displayName: null, name: "guest-1", tier: "read", remoteManage: false };
let status: Record<string, unknown> = {};
const pair = vi.fn();
vi.mock("./lib/http-transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/http-transport")>()),
  HttpTransport: class {},
  fetchStatus: async () => ({ ...status }),
  pairBrowser: (...args: unknown[]) => (pair as (...a: unknown[]) => unknown)(...args),
  logoutBrowser: async () => {},
}));
import PairBrowser from "./PairBrowser.svelte";
import { WebCallError } from "./lib/http-transport";

const memory = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: {
    getItem: (key: string) => memory.get(key) ?? null,
    setItem: (key: string, value: string) => void memory.set(key, String(value)),
    removeItem: (key: string) => void memory.delete(key),
    clear: () => memory.clear(),
  },
});

let destroy: (() => void) | undefined;
afterEach(() => { vi.useRealTimers(); destroy?.(); destroy = undefined; document.body.innerHTML = ""; localStorage.clear(); pair.mockReset(); location.hash = ""; status = {}; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render() {
  const target = document.createElement("div");
  document.body.append(target);
  const onPaired = vi.fn();
  const instance = mount(PairBrowser, { target, props: { onPaired, existingSession: null } });
  destroy = () => unmount(instance);
  return { target, onPaired };
}
const open = (extra: Record<string, unknown> = {}) => ({ ui: true, guestOpen: false, secure: false, guestEntryOpen: true, guestEntryRequiresCode: false, ...extra });
async function submitForm(target: HTMLElement) {
  target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle();
}
function type(target: HTMLElement, value: string) {
  const input = target.querySelector<HTMLInputElement>("[data-testid=guest-code]")!;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("the guest entry page follows the host's current rules", () => {
  it("drops the code field and joins without a code when the host turns the requirement off after the page loaded", async () => {
    location.hash = "#guest";
    localStorage.setItem("burrata.guest.deviceName", "Kitchen");
    status = open({ guestEntryRequiresCode: true });
    const { target, onPaired } = render();
    await settle();
    expect(target.querySelector("[data-testid=guest-code]")).not.toBeNull();
    status = open({ guestEntryRequiresCode: false });
    pair.mockResolvedValue(session);
    await submitForm(target);
    expect(pair).toHaveBeenCalledTimes(1);
    expect(pair.mock.calls[0][0]).toMatchObject({ guest_entry: true, name: "Kitchen" });
    expect(pair.mock.calls[0][0]).not.toHaveProperty("code");
    expect(onPaired).toHaveBeenCalled();
  });

  it("notices a regenerated code on a wrong-code answer and asks for the new one", async () => {
    location.hash = "#guest";
    status = open({ guestEntryRequiresCode: true });
    const { target, onPaired } = render();
    await settle();
    type(target, "ABCD2345");
    pair.mockRejectedValue(new WebCallError("that code is wrong or has expired", "INVALID_CODE", 401));
    await submitForm(target);
    expect(pair.mock.calls[0][0]).toMatchObject({ guest_entry: true, code: "ABCD2345" });
    expect(onPaired).not.toHaveBeenCalled();
    expect(target.querySelector("[data-testid=guest-notice]")?.textContent).toContain("ask for the new one");
    expect((target.querySelector("[data-testid=guest-code]") as HTMLInputElement).value).toBe("");
  });

  it("tells the guest when the code requirement went away after a failed try", async () => {
    location.hash = "#guest";
    status = open({ guestEntryRequiresCode: true });
    const { target } = render();
    await settle();
    type(target, "ABCD2345");
    pair.mockImplementationOnce(async () => { status = open({ guestEntryRequiresCode: false }); throw new WebCallError("nope", "INVALID_CODE", 401); });
    await submitForm(target);
    expect(target.querySelector("[data-testid=guest-code]")).toBeNull();
    expect(target.querySelector("[data-testid=guest-notice]")?.textContent).toContain("no longer asks for a code");
  });

  it("keeps letters in the guest code as the host generated them", async () => {
    location.hash = "#guest";
    status = open({ guestEntryRequiresCode: true });
    const { target } = render();
    await settle();
    type(target, "K7MQ-4XZP");
    pair.mockResolvedValue(session);
    await submitForm(target);
    expect(pair.mock.calls[0][0]).toMatchObject({ code: "K7MQ-4XZP" });
  });

  it("re-reads the status periodically and on focus, and says when sharing closed and reopened", async () => {
    vi.useFakeTimers();
    location.hash = "#guest";
    status = open({ guestEntryRequiresCode: true });
    const { target } = render();
    await vi.advanceTimersByTimeAsync(0);
    expect(target.querySelector("[data-testid=guest-code]")).not.toBeNull();
    status = open({ guestEntryRequiresCode: false });
    await vi.advanceTimersByTimeAsync(10_500);
    expect(target.querySelector("[data-testid=guest-code]")).toBeNull();
    expect(target.querySelector("[data-testid=guest-notice]")?.textContent).toContain("no longer asks");
    status = open({ guestEntryOpen: false });
    window.dispatchEvent(new Event("focus"));
    await vi.advanceTimersByTimeAsync(0);
    expect(target.textContent).toContain("Guest sharing is closed");
    status = open({ guestEntryRequiresCode: true });
    window.dispatchEvent(new Event("focus"));
    await vi.advanceTimersByTimeAsync(0);
    expect(target.querySelector("[data-testid=guest-code]")).not.toBeNull();
    expect(target.querySelector("[data-testid=guest-notice]")?.textContent).toContain("open again");
  });
});

describe("the LAN guest listener", () => {
  it("shows the guest entry, not the owner pairing box, when the address has no #guest", async () => {
    location.hash = "";
    status = open({ lanGuest: true });
    const { target } = render();
    await settle();
    expect(target.querySelector("[data-testid=guest-join]")).not.toBeNull();
    expect(target.querySelector("[data-testid=pair-code]")).toBeNull();
  });

  it("a home-screen icon starts guests on the guest page and leaves the owner's start address alone", async () => {
    const link = document.head.appendChild(Object.assign(document.createElement("link"), { rel: "manifest", href: "/manifest.webmanifest" }));
    location.hash = "";
    status = open({ lanGuest: false, secure: true });
    render();
    await settle();
    expect(link.getAttribute("href")).toBe("/manifest.webmanifest");
    status = open({ lanGuest: true });
    render();
    await settle();
    expect(link.getAttribute("href")).toBe("/manifest-guest.webmanifest");
    link.remove();
    expect(JSON.parse(guestManifest)).toEqual({ ...JSON.parse(ownerManifest), id: "/guest", start_url: "/#guest" });
  });

  it("an owner listener still shows the pairing box without #guest", async () => {
    status = open({ lanGuest: false, secure: true });
    const { target } = render();
    await settle();
    expect(target.querySelector("[data-testid=pair-code]")).not.toBeNull();
  });
});
