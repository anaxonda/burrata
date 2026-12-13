// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const h = vi.hoisted(() => ({ calls: [] as [string, unknown][] }));
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  call: async (tool: string, args: unknown) => { h.calls.push([tool, args]); return { active: true, partyName: "Lena's party", settings: { hostName: "Lena's party" }, link: null }; },
}));
vi.mock("./lib/transport", () => ({ transport: () => ({}) }));
vi.mock("./ShareQrView.svelte", () => ({ default: () => {} }));
import PartySection from "./PartySection.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); document.body.innerHTML = ""; h.calls = []; });

describe("PartySection party name", () => {
  it("saves the name through set_party_settings as hostName", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true, intervalMs: 60_000 } });
    destroy = () => unmount(instance);
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await new Promise((r) => setTimeout(r, 0)); await tick();
    const input = target.querySelector("[data-testid=party-host-name]") as HTMLInputElement;
    expect(input.value).toBe("Lena's party");
    input.value = "Friday night";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
    await new Promise((r) => setTimeout(r, 0));
    expect(h.calls).toContainEqual(["set_party_settings", { arguments: { hostName: "Friday night" } }]);
  });
});
