// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  playable: (url: string) => url,
  call: async () => ({
    active: true,
    connected: 4,
    nowPlaying: { entryId: "e0", track: { id: "n", title: "Big Song", artist: "Band" }, addedBy: "Ann" },
    queue: [{ entryId: "e1", track: { id: "q", title: "Next Song", artist: "Band" }, addedBy: "Bob" }],
    link: { code: "A", display: "A", url: null, link: "https://h/#party=A", qrSvg: "<svg id=\"kq\"></svg>", expiresAt: 0 },
  }),
}));
vi.mock("./lib/transport", () => ({ transport: () => ({}) }));
import PartyKiosk from "./PartyKiosk.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }

describe("PartyKiosk", () => {
  it("shows a large now playing with who added it, the next tracks and the party QR", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const onclose = vi.fn();
    const instance = mount(PartyKiosk, { target, props: { onclose, intervalMs: 60_000 } });
    destroy = () => unmount(instance);
    await settle();
    expect(target.querySelector("[data-testid=kiosk-title]")!.textContent).toBe("Big Song");
    expect(target.textContent).toContain("added by Ann");
    expect(target.textContent).toContain("Next Song");
    expect(target.querySelector("#kq")).not.toBeNull();
    expect(target.querySelector("[data-testid=kiosk-guests]")!.textContent).toBe("4 here");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(onclose).toHaveBeenCalled();
  });
});
