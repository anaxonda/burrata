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

const saved = { deviceName: "Kitchen", session: { queue: [{ id: "t1", title: "Night Drive" }], index: 0 } };
function attach(other: unknown) {
  const player = { otherSession: vi.fn(async () => other), continueHere: vi.fn(async () => {}), output: null };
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
  const player = attach(saved);
  mounted = mount(WebOfferBanner, { target: document.body, props: { phone: true } });
  await new Promise(resolve => setTimeout(resolve, 0)); flushSync();
  expect(document.querySelector(".web-offer-banner")).toBeNull();
  expect(document.querySelector(".continue-chip")?.textContent).toContain("Continue here");
  document.querySelector<HTMLButtonElement>('[aria-label="Dismiss Continue here"]')!.click();
  flushSync();
  expect(document.querySelector(".continue-chip")).toBeNull();
  expect(player.continueHere).not.toHaveBeenCalled();
});
