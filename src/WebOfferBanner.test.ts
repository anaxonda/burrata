// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { flushSync, mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import WebOfferBanner from "./WebOfferBanner.svelte";
import { webDevice } from "./lib/web-device.svelte";

let mounted: unknown = null;
afterEach(() => { if (mounted) unmount(mounted as never); mounted = null; webDevice.detach(); document.body.innerHTML = ""; });

const saved = { deviceId: "kitchen", updatedAt: new Date().toISOString(), deviceName: "Kitchen", session: { queue: [{ id: "t1", title: "Night Drive" }], index: 0 } };
function attach(other: unknown) {
  const player = { deviceId: "local", otherSession: vi.fn(async () => other), continueHere: vi.fn(async () => {}), output: null };
  webDevice.attach(player as never, { signStream: vi.fn() } as never, false);
  return player;
}

describe("WebOfferBanner", () => {
  it("shows nothing when no other device offers a session", async () => {
    attach(null);
    mounted = mount(WebOfferBanner, { target: document.body });
    await Promise.resolve(); flushSync();
    expect(document.querySelector(".web-offer-banner")).toBeNull();
  });

  it("offers the other session and continues it on tap", async () => {
    const player = attach(saved);
    mounted = mount(WebOfferBanner, { target: document.body });
    await new Promise((r) => setTimeout(r, 0)); flushSync();
    const button = document.querySelector<HTMLButtonElement>(".web-offer-banner .continue-here")!;
    expect(button.textContent).toContain("Night Drive");
    expect(button.textContent).toContain("Kitchen");
    button.click();
    await new Promise((r) => setTimeout(r, 0)); flushSync();
    expect(player.continueHere).toHaveBeenCalledWith(saved);
    expect(document.querySelector(".web-offer-banner")).toBeNull();
  });
});

it("dismisses the phone chip without accepting the session", async () => {
  const player = attach({ ...saved, deviceId: "phone-source" });
  mounted = mount(WebOfferBanner, { target: document.body, props: { phone: true } });
  await new Promise(resolve => setTimeout(resolve, 0)); flushSync();
  expect(document.querySelector(".web-offer-banner")).toBeNull();
  expect(document.querySelector(".continue-chip")?.textContent).toContain("Continue here");
  document.querySelector<HTMLButtonElement>('[aria-label="Dismiss Continue here"]')!.click();
  flushSync();
  expect(document.querySelector(".continue-chip")).toBeNull();
  expect(player.continueHere).not.toHaveBeenCalled();
});

describe("handoff lifecycle", () => {
  afterEach(() => vi.useRealTimers());

  it("expires a visible offer even without another poll", async () => {
    vi.useFakeTimers();
    attach({ ...saved, deviceId: "expiring", updatedAt: new Date(Date.now() - 299_000).toISOString() });
    mounted = mount(WebOfferBanner, { target: document.body });
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(document.querySelector(".continue-here")).toBeTruthy();
    await vi.advanceTimersByTimeAsync(1000);
    flushSync();
    expect(document.querySelector(".continue-here")).toBeNull();
  });

  it("clears a disconnected offer on the next poll", async () => {
    vi.useFakeTimers();
    const player = attach({ ...saved, deviceId: "remote" });
    await vi.advanceTimersByTimeAsync(0);
    expect(webDevice.other).toBeTruthy();
    player.otherSession.mockResolvedValue(null);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(webDevice.other).toBeNull();
  });

  it("remembers a desktop dismissal across progress saves and reattachment, allowing a new offer", async () => {
    vi.useFakeTimers();
    const session = { ...saved.session, offerId: "first" };
    attach({ ...saved, session });
    mounted = mount(WebOfferBanner, { target: document.body });
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    document.querySelector<HTMLButtonElement>('[aria-label="Dismiss Continue here"]')!.click();
    expect(webDevice.other).toBeNull();
    await vi.advanceTimersByTimeAsync(1000);
    const player = attach({ ...saved, updatedAt: new Date().toISOString(), session: { ...session, position: 3 } });
    await vi.advanceTimersByTimeAsync(0);
    expect(webDevice.other).toBeNull();
    player.otherSession.mockResolvedValue({ ...saved, session: { ...session, offerId: "second" } });
    await vi.advanceTimersByTimeAsync(15_000);
    expect(webDevice.other?.session.offerId).toBe("second");
  });
});
