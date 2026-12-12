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
    useDaemon: vi.fn(async () => { output.current = "daemon"; listeners.forEach((h) => h()); }),
    useDevice: vi.fn(async () => { output.current = "device"; listeners.forEach((h) => h()); }),
  };
  return output;
}

let mounted: unknown = null;
afterEach(() => { if (mounted) unmount(mounted as never); mounted = null; document.body.innerHTML = ""; });

function render(output: ReturnType<typeof fakeOutput>, variant: "bar" | "phone" = "bar") {
  mounted = mount(OutputSelector, { target: document.body, props: { output: output as never, variant } });
  flushSync();
}

describe("OutputSelector", () => {
  it("offers This device and the server speakers", () => {
    render(fakeOutput({ available: true, reason: null, serverName: "studio", owner: null }));
    const options = [...document.querySelectorAll("option")].map((o) => o.textContent);
    expect(options).toEqual(["This device", "studio speakers"]);
  });

  it("labels the embedded server as this phone, with no server wording", () => {
    render(fakeOutput({ available: true, reason: null, serverName: "Burrata server", ownDevice: "This phone", owner: null }, "daemon"));
    expect([...document.querySelectorAll("option")].map((o) => o.textContent)).toEqual(["This phone"]);
    expect(document.body.textContent).not.toMatch(/server/i);
  });

  it("hides the option and says why when the server has no usable speakers", () => {
    render(fakeOutput({ available: false, reason: "The server has no audio output device", serverName: "studio", owner: null }));
    expect(document.querySelector("select")).toBeNull();
    expect(document.body.textContent).toContain("The server has no audio output device");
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
    select.value = "device";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve(); flushSync();
    expect(output.useDevice).toHaveBeenCalled();
  });

  it("phone variant is one speaker control, and unavailable speakers explain themselves on tap", () => {
    render(fakeOutput({ available: true, reason: null, serverName: "studio", owner: null }), "phone");
    expect(document.querySelector(".output-phone select")).not.toBeNull();
    unmount(mounted as never); document.body.innerHTML = "";
    render(fakeOutput({ available: false, reason: "No audio device", serverName: "studio", owner: null }), "phone");
    expect(document.querySelector(".output-phone-reason")).toBeNull();
    document.querySelector<HTMLButtonElement>(".output-phone-unavailable button")!.click(); flushSync();
    expect(document.querySelector(".output-phone-reason")?.textContent).toContain("No audio device");
  });
});

it("opens the phone output sheet with only Burrata targets and sharing actions", () => {
  const output = fakeOutput({ available: true, serverName: "Studio" });
  const onSharing = vi.fn();
  mounted = mount(PhoneOutput, { target: document.body, props: { output, sharing: "sharing", onSharing } });
  flushSync();
  const chip = document.querySelector<HTMLButtonElement>(".device-chip.sharing")!;
  expect(chip.textContent?.trim()).toBe("");
  expect(chip.title).toBe("This device");
  chip.click(); flushSync();
  const select = document.querySelector("dialog select")!;
  expect([...select.querySelectorAll("option")].map(o => o.textContent)).toEqual(["This device", "Studio speakers"]);
  (select as HTMLSelectElement).value = "daemon";
  select.dispatchEvent(new Event("change", { bubbles: true })); flushSync();
  expect(chip.title).toBe("Studio");
  expect(document.querySelector("dialog")?.textContent).toContain("Share on network");
  [...document.querySelectorAll("dialog button")].find(button => button.textContent === "Start party")!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  expect(onSharing).toHaveBeenCalled();
});

it.each(["This phone", "This computer"])("uses the own-device label %s in the tooltip and output sheet", ownDevice => {
  const output = fakeOutput({ available: true, serverName: "Burrata server", ownDevice }, "daemon");
  mounted = mount(PhoneOutput, { target: document.body, props: { output, sharing: "off", onSharing: vi.fn() } });
  flushSync();
  const chip = document.querySelector<HTMLButtonElement>(".device-chip")!;
  expect(chip.title).toBe(ownDevice);
  chip.click();
  flushSync();
  expect(document.querySelector("dialog option")?.textContent).toBe(ownDevice);
  expect(document.querySelector("dialog")?.textContent).not.toMatch(/server/i);
});
