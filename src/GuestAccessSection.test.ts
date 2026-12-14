// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let policy: unknown = null;
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    if (command === "get_guest_access") return { policy, link: "https://burrata.example/#guest", guests: [{ id: "g1", name: "guest-ab", expiresAt: null, permissions: policy }] };
    if (command === "list_collections") return [{ id: "p1", name: "Road" }];
    return {};
  },
}));
import GuestAccessSection from "./GuestAccessSection.svelte";

let instance: unknown;
afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; calls.length = 0; policy = null; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
async function render(props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(GuestAccessSection, { target, props });
  await settle();
}
const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);

describe("GuestAccessSection", () => {
  it("is hidden while sharing is off", async () => {
    await render({ running: false });
    expect(byId("guest-access")).toBeNull();
  });

  it("does not turn on network visibility when opening the guest QR dialog", async () => {
    const ensureSharing = vi.fn(async () => true);
    await render({ running: false, showLink: true, ensureSharing });
    expect(document.querySelector("#guest-link-title")?.textContent).toBe("Guest QR & link");
    expect(ensureSharing).not.toHaveBeenCalled();
  });

  it("starts minimal only after explicitly opening guest admission", async () => {
    await render({ running: true, showLink: true });
    expect(calls.some((c) => c.command === "set_guest_access")).toBe(false);
    byId("guest-start")!.click();
    await settle();
    const set = calls.find((c) => c.command === "set_guest_access");
    expect(set?.args).toMatchObject({ admission: "start", permissions: { searchOnline: false, playback: "none", library: { mode: "none" }, spotify: "off", youtube: "off" } });
  });

  it("lists guests with lasting access and remove, and hints at a reserved address", async () => {
    policy = { library: { mode: "none", playlists: [] }, editPlaylists: { mode: "none", playlists: [] }, playback: "none" };
    await render({ running: true });
    byId("guest-keep")!.click();
    await settle();
    expect(calls.some((c) => c.command === "give_guest_lasting_access")).toBe(true);
    byId("guest-remove")!.click();
    await settle();
    expect(calls.some((c) => c.command === "revoke_paired_device" && c.args?.deviceId === "g1")).toBe(true);
    expect(byId("guest-defaults")!.textContent).toContain("Reserve this computer's address");
  });
});
