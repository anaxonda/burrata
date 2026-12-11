// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { flushSync, mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import OutputSelector from "./OutputSelector.svelte";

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

function render(output: ReturnType<typeof fakeOutput>) {
  mounted = mount(OutputSelector, { target: document.body, props: { output: output as never } });
  flushSync();
}

describe("OutputSelector", () => {
  it("offers This device and the server speakers", () => {
    render(fakeOutput({ available: true, reason: null, serverName: "studio", owner: null }));
    const options = [...document.querySelectorAll("option")].map((o) => o.textContent);
    expect(options).toEqual(["This device", "studio speakers"]);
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
});
