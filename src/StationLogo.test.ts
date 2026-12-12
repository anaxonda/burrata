// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const call = vi.fn();
vi.mock("./lib/api", () => ({ call: (...args: unknown[]) => call(...args) }));

import StationLogo from "./StationLogo.svelte";
import { resetStationLogoCache } from "./lib/radio-station-art";

beforeEach(() => { call.mockReset(); resetStationLogoCache(); });
const mounted: unknown[] = [];
afterEach(() => { mounted.splice(0).forEach(m => unmount(m as never)); document.body.innerHTML = ""; });

function render(component: unknown, props: Record<string, unknown>) {
  const container = document.createElement("div");
  document.body.append(container);
  mounted.push(mount(component as never, { target: container, props }));
  return { container };
}
async function waitFor(check: () => void) {
  for (let i = 0; i < 50; i++) { await tick(); try { check(); return; } catch { await new Promise(r => setTimeout(r, 5)); } }
  check();
}

describe("StationLogo", () => {
  it("shows an https logo directly without asking the host", () => {
    const { container } = render(StationLogo, { stationId: "a", favicon: "https://x/logo.png" });
    expect(container.querySelector("img")?.getAttribute("src")).toBe("https://x/logo.png");
    expect(call).not.toHaveBeenCalled();
  });

  it("replaces a plain-http logo with the host-resolved image", async () => {
    call.mockResolvedValue("data:image/png;base64,AA");
    const { container } = render(StationLogo, { stationId: "b", favicon: "http://x/logo.png" });
    await waitFor(() => expect(container.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,AA"));
    expect(call).toHaveBeenCalledWith("resolve_radio_station_artwork", { stationId: "b" });
  });

  it("draws the placeholder when nothing resolves", async () => {
    call.mockResolvedValue(null);
    const { container } = render(StationLogo, { stationId: "c", favicon: null });
    await waitFor(() => expect(call).toHaveBeenCalled());
    expect(container.querySelector("img")).toBeNull();
    expect(container.textContent).toContain("♫");
  });
});
