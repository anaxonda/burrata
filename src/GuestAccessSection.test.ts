// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let policy: unknown = null;
let guestPermissions: unknown = null;
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    if (command === "get_guest_access") return { policy, link: "https://burrata.example/#guest", guests: [{ id: "g1", name: "guest-ab", expiresAt: null, permissions: guestPermissions ?? policy }] };
    if (command === "list_collections") return [{ id: "p1", name: "Road" }];
    return {};
  },
}));
import GuestAccessSection from "./GuestAccessSection.svelte";

let instance: unknown;
afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; calls.length = 0; policy = null; guestPermissions = null; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
async function render(props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(GuestAccessSection, { target, props });
  await settle();
}
const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);

describe("GuestAccessSection", () => {
  it("defaults party starting off and saves the grant separately for new and connected guests", async () => {
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    const control = (parent: HTMLElement) => [...parent.querySelectorAll("label")]
      .find((label) => label.textContent?.includes("Allow guests to start a party"))!.querySelector<HTMLInputElement>("input")!;
    const defaults = byId("guest-defaults")!;
    expect(control(defaults).checked).toBe(false);
    control(defaults).click();
    await tick();
    expect(calls.some((call) => call.command === "set_guest_access")).toBe(false);
    byId("guest-defaults-save")!.click();
    await settle();
    expect(calls.filter((call) => call.command === "set_guest_access")).toMatchObject([
      { args: { permissions: { canStartParty: true } } },
    ]);
    byId("guest-edit")!.click();
    await settle();
    const guest = control(byId("guest-list")!);
    expect(guest.checked).toBe(false);
    guest.click();
    await settle();
    expect(calls.filter((call) => call.command === "set_guest_access").slice(-1)[0]?.args).toMatchObject({
      guestId: "g1", permissions: { canStartParty: true },
    });
  });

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
    policy = { searchOnline: true, playback: "full", duration: "untilStopped", requireCode: true };
    await render({ running: true, showLink: true });
    const dialog = document.querySelector('[role="dialog"]')!;
    expect(dialog.querySelector("select")?.value).toBe("today");
    expect(dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')?.checked).toBe(false);
    expect(dialog.querySelector("details")?.open).toBe(false);
    expect(dialog.querySelector("a")).toBeNull();
    expect(calls.some((c) => c.command === "set_guest_access")).toBe(false);
    byId("guest-start")!.click();
    await settle();
    const set = calls.find((c) => c.command === "set_guest_access");
    expect(set?.args).toMatchObject({ admission: "start", permissions: { duration: "today", requireCode: false, searchOnline: false, playback: "none", library: { mode: "none" }, spotify: "off", youtube: "off" } });
  });

  it("keeps invitation edits local until Create link", async () => {
    await render({ running: true, showLink: true });
    const permissions = document.querySelector<HTMLDetailsElement>('[role="dialog"] details')!;
    permissions.open = true;
    const search = [...permissions.querySelectorAll("label")].find((label) => label.textContent?.includes("Search online"))!;
    search.querySelector("input")!.click();
    await settle();
    expect(calls.filter((c) => c.command === "set_guest_access")).toEqual([]);
    byId("guest-start")!.click();
    await settle();
    expect(calls.filter((c) => c.command === "set_guest_access")).toMatchObject([
      { args: { admission: "start", permissions: { searchOnline: true, playback: "none" } } },
    ]);
  });

  it("saves guest defaults from settings without changing existing guest overrides", async () => {
    policy = { duration: "oneHour", requireCode: true, searchOnline: true };
    guestPermissions = { duration: "today", requireCode: false, searchOnline: false, playback: "none" };
    await render({ running: true });
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    byId("guest-permissions")!.click();
    await settle();
    const defaults = byId("guest-defaults") as HTMLDetailsElement;
    expect(defaults.querySelector("summary")?.textContent).toContain("1 hour");
    expect(defaults.querySelector("summary")?.textContent).toContain("Code required");
    defaults.open = true;
    const duration = [...defaults.querySelectorAll("label")].find((label) => label.textContent?.includes("Link duration"))!.querySelector("select")!;
    duration.value = "untilStopped";
    duration.dispatchEvent(new Event("change", { bubbles: true }));
    const code = [...defaults.querySelectorAll("label")].find((label) => label.textContent?.includes("Require a code"))!.querySelector("input")!;
    code.click();
    const search = [...defaults.querySelectorAll("label")].find((label) => label.textContent?.includes("Search online"))!.querySelector("input")!;
    search.click();
    await settle();
    expect(calls.filter((c) => c.command === "set_guest_access")).toEqual([]);
    byId("guest-defaults-save")!.click();
    await settle();
    const set = calls.find((c) => c.command === "set_guest_access");
    expect(set?.args?.guestId).toBeUndefined();
    expect(set?.args).toMatchObject({ permissions: { duration: "untilStopped", requireCode: false, searchOnline: false } });
    byId("guest-edit")!.click();
    await settle();
    const guestEditor = byId("guest-list")!;
    const guestSearch = [...guestEditor.querySelectorAll("label")].find((label) => label.textContent?.includes("Search online"))!.querySelector("input")!;
    expect(guestSearch.checked).toBe(false);
  });

  it("lists guests with lasting access and remove, and shows access status", async () => {
    policy = { library: { mode: "none", playlists: [] }, editPlaylists: { mode: "none", playlists: [] }, playback: "none" };
    await render({ running: true });
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(Array.from(document.querySelectorAll("button")).some((button) => button.textContent?.includes("Guest QR"))).toBe(false);
    byId("guest-permissions")!.click();
    await settle();
    const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
    try {
      byId("guest-keep")!.click();
      expect(calls.some((c) => c.command === "give_guest_lasting_access")).toBe(false);
      byId("guest-keep")!.click();
      expect(confirm).toHaveBeenCalledTimes(2);
    } finally { confirm.mockRestore(); }
    await settle();
    expect(calls.some((c) => c.command === "give_guest_lasting_access")).toBe(true);
    byId("guest-remove")!.click();
    await settle();
    expect(calls.some((c) => c.command === "revoke_paired_device" && c.args?.deviceId === "g1")).toBe(true);
    expect(byId("guest-access")!.textContent).toContain("Guest access off");
  });
});
