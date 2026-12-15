// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { flushSync, mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import OutputSelector from "./OutputSelector.svelte";
import PhoneOutput from "./PhoneOutput.svelte";

function fakeOutput(status: unknown, target: "device" | "daemon" = "device") {
  const listeners = new Set<() => void>();
  const output = {
    speakers: status,
    current: target,
    switching: false,
    lastError: null as string | null,
    onChange: (h: () => void) => { listeners.add(h); return () => listeners.delete(h); },
    refresh: vi.fn(async () => status),
    updateStatus: (next: unknown) => { output.speakers = next; listeners.forEach((handler) => handler()); },
    useDaemon: vi.fn(async () => { output.current = "daemon"; listeners.forEach((h) => h()); }),
    useDevice: vi.fn(async () => { output.current = "device"; listeners.forEach((h) => h()); }),
  };
  return output;
}

let mounted: unknown = null;
afterEach(() => { if (mounted) unmount(mounted as never); mounted = null; document.body.innerHTML = ""; });

function render(output: ReturnType<typeof fakeOutput>, variant: "bar" | "phone" | "menu" = "bar") {
  mounted = mount(OutputSelector, { target: document.body, props: { output: output as never, variant } });
  flushSync();
}

describe("OutputSelector", () => {
  it("offers This device and the server speakers", () => {
    render(fakeOutput({ available: true, reason: null, serverName: "studio", owner: null }));
    const options = [...document.querySelectorAll("option")].map((o) => o.textContent);
    expect(options).toEqual(["This device", "studio speakers"]);
  });

  it("hides the output picker for the embedded server on the same device", () => {
    render(fakeOutput({ available: true, reason: null, serverName: "Burrata server", ownDevice: "This phone", owner: null }, "daemon"));
    expect(document.querySelector(".output-icon, select")).toBeNull();
  });

  it.each(["bar", "menu", "phone"] as const)("only shows the %s picker for available remote speakers", variant => {
    const output = fakeOutput({ available: false, reason: "No audio device", serverName: "studio" });
    render(output, variant);
    expect(document.querySelector(".output-icon, .output-selector")).toBeNull();
    output.updateStatus({ available: true, serverName: "studio" });
    flushSync();
    expect(document.querySelector('[aria-label="Playback output"]')).not.toBeNull();
    output.updateStatus(null);
    flushSync();
    expect(document.querySelector(".output-icon, .output-selector")).toBeNull();
  });

  it("shows nothing before the server has answered", () => {
    render(fakeOutput(null));
    expect(document.querySelector("select")).toBeNull();
  });

  it("switches output through the controller and shows the remote-control state", async () => {
    const output = fakeOutput({ available: true, reason: null, serverName: "studio", owner: null });
    render(output);
    const select = document.querySelector("select")!;
    select.value = "daemon";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve(); flushSync();
    expect(output.useDaemon).toHaveBeenCalled();
    expect(document.querySelector(".output-remote")?.textContent).toMatch(/Controlling/);
    output.updateStatus({ available: false, reason: "No audio device", serverName: "studio" });
    flushSync();
    expect(select.querySelector<HTMLOptionElement>('option[value="daemon"]')?.disabled).toBe(true);
    select.value = "device";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve(); flushSync();
    expect(output.useDevice).toHaveBeenCalled();
  });

});

it("opens the phone output sheet with only playback outputs (no sharing or party entries)", () => {
  const output = fakeOutput({ available: true, serverName: "Studio" });
  mounted = mount(PhoneOutput, { target: document.body, props: { output } });
  flushSync();
  const chip = document.querySelector<HTMLButtonElement>(".device-chip")!;
  expect(chip.textContent?.trim()).toBe("");
  expect(chip.title).toBe("This device");
  chip.click(); flushSync();
  const select = document.querySelector("dialog select")!;
  expect([...select.querySelectorAll("option")].map(o => o.textContent)).toEqual(["This device", "Studio speakers"]);
  (select as HTMLSelectElement).value = "daemon";
  select.dispatchEvent(new Event("change", { bubbles: true })); flushSync();
  expect(chip.title).toBe("Studio");
  expect(document.querySelector("dialog")?.textContent).not.toMatch(/Share on network|party/i);
});

it("offers phone output only while a distinct server reports available speakers", () => {
  const output = fakeOutput(null);
  mounted = mount(PhoneOutput, { target: document.body, props: { output } });
  flushSync();
  expect(document.querySelector(".device-chip")).toBeNull();
  output.updateStatus({ available: true, serverName: "Local Burrata", ownDevice: "This phone" });
  flushSync();
  expect(document.querySelector(".device-chip")).toBeNull();
  output.updateStatus({ available: true, serverName: "Studio" });
  flushSync();
  const chip = document.querySelector<HTMLButtonElement>(".device-chip")!;
  chip.click();
  flushSync();
  expect(document.querySelector('dialog[aria-label="Play on"]')).not.toBeNull();
  output.updateStatus({ available: false, serverName: "Studio", reason: "No audio device" });
  flushSync();
  expect(document.querySelector(".device-chip, dialog")).toBeNull();
  expect(output.refresh).not.toHaveBeenCalled();
});
