// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const h = vi.hoisted(() => ({
  calls: [] as [string, unknown][],
  hostPlaybackEngine: undefined as boolean | undefined,
  active: true,
  partyId: "",
}));
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true, hostPlaybackEngine: h.hostPlaybackEngine }),
  call: async (tool: string, args: unknown) => { h.calls.push([tool, args]); if (tool === "get_guest_access") return { guests: [] }; if (tool === "list_collections" || tool === "get_radio_stations") return []; return { ...(h.partyId ? { partyId: h.partyId, defaults: { lyrics: true } } : {}), active: h.active, partyName: "Lena's party", settings: { hostName: "Lena's party", queueLimit: 3, skipMode: "vote" }, link: null, guests: [{ id: "g1", name: "Ann", connected: true, pending: 2, adds: 2, joinedAt: 0 }] }; },
}));
vi.mock("./lib/transport", () => ({ transport: () => ({}) }));
vi.mock("./ShareQrView.svelte", () => ({ default: () => {} }));
import PartySection from "./PartySection.svelte";
import ConfirmHost from "./ConfirmHost.svelte";
import { answerConfirm, confirmState } from "./lib/confirm.svelte";

async function openPartyPermissions(target: HTMLElement) {
  target.querySelector<HTMLButtonElement>("#guest-permissions")!.click();
  await tick();
  target.querySelector<HTMLButtonElement>("#party-permissions-tab")!.click();
  await tick();
}

let destroy: (() => void) | undefined;
afterEach(() => {
  destroy?.();
  document.body.innerHTML = "";
  h.calls = [];
  h.hostPlaybackEngine = undefined;
  h.active = true;
  h.partyId = "";
});

describe("PartySection party name", () => {
  it("saves the name through set_party_settings as hostName", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true, intervalMs: 60_000 } });
    destroy = () => unmount(instance);
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await new Promise((r) => setTimeout(r, 0)); await tick();
    await openPartyPermissions(target);
    await tick();
    expect(target.querySelectorAll("dialog details[open]")).toHaveLength(0);
    expect(target.querySelectorAll("dialog summary small")).toHaveLength(7);
    const input = target.querySelector("[data-testid=party-host-name]") as HTMLInputElement;
    expect(input.value).toBe("Lena's party");
    input.value = "Friday night";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
    await tick();
    expect(h.calls.some(([tool]) => tool === "set_party_settings")).toBe(false);
    target.querySelector<HTMLButtonElement>("[data-testid=party-save]")!.click();
    await new Promise((r) => setTimeout(r, 0));
    expect(h.calls).toContainEqual(["set_party_settings", { arguments: { hostName: "Friday night" } }]);
  });
});

/** Open a choice setting and pick one of its entries. */
async function choose(trigger: HTMLButtonElement, value: string) {
  trigger.click();
  await tick();
  document.querySelector<HTMLButtonElement>(`[data-action="${value}"]`)!.click();
  await tick(); await tick();
}

describe("PartySection start options", () => {
  it("starts with the chosen queue option and exposes the pause setting", async () => {
    h.active = false;
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true, intervalMs: 60_000 } });
    destroy = () => unmount(instance);
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await new Promise((r) => setTimeout(r, 0)); await tick();
    const select = target.querySelector<HTMLSelectElement>("[data-testid=party-start-with]")!;
    expect(select.value).toBe("currentQueue");
    select.value = "empty";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await tick();
    target.querySelector<HTMLButtonElement>("[data-testid=party-start]")!.click();
    await new Promise((r) => setTimeout(r, 0));
    expect(h.calls).toContainEqual(["party_start", { arguments: { startWith: "empty" } }]);
    await openPartyPermissions(target);
    await tick();
    const ai = [...target.querySelectorAll("label")].find(l => l.textContent?.includes("Use AI to find songs"))!.querySelector("input")!;
    expect(ai.checked).toBe(true);
    ai.click();
    for (const id of ["party-catalog-pages", "party-lyrics"]) {
      const toggle = target.querySelector<HTMLInputElement>("#" + id)!;
      expect(toggle.checked).toBe(true);
      toggle.click();
    }
    const pause = target.querySelector<HTMLButtonElement>("[data-testid=party-pause-control] button")!;
    expect(pause.getAttribute("aria-label")).toBe("Who can pause: Only the host");
    await choose(pause, "everyone");
    expect(target.querySelector<HTMLInputElement>("[data-testid=party-saved-music]")).not.toBeNull();
    await tick();
    target.querySelector<HTMLButtonElement>("[data-testid=party-save]")!.click();
    await new Promise((r) => setTimeout(r, 0));
    expect(h.calls).toContainEqual(["set_party_settings", { arguments: { pauseControl: "everyone", aiMatching: false, catalogPages: false, lyrics: false } }]);
  });
});

describe("PartySection shared playlists", () => {
  it("saves what the host chooses as one library access record", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true, intervalMs: 60_000 } });
    destroy = () => unmount(instance);
    const wait = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); };
    await wait();
    await openPartyPermissions(target);
    await wait();
    const panel = target.querySelector("[data-testid=party-panel]")!;
    const mode = [...panel.querySelectorAll("label")].find((l) => l.textContent?.includes("Share playlists"))!.querySelector("select")!;
    expect(mode.value).toBe("none");
    mode.value = "all";
    mode.dispatchEvent(new Event("change", { bubbles: true }));
    target.querySelector<HTMLInputElement>("[data-testid=party-saved-music]")!.click();
    await wait();
    expect(panel.querySelector("summary small")?.textContent).toBe("Online search and your library");
    target.querySelector<HTMLButtonElement>("[data-testid=party-save]")!.click();
    await wait();
    expect(h.calls).toContainEqual(["set_party_settings", { arguments: { libraryAccess: { savedLibrary: true, jellyfin: false, subsonic: false, playlists: { mode: "all", playlists: [] } } } }]);
  });
});

describe("PartySection confirmations", () => {
  it.each([
    ["party_end", "End “Lena's party”?", { arguments: { savePlaylist: true } }],
    ["party_block_guest", "Block Ann?", { arguments: { guestId: "g1", removeQueued: true } }],
  ])("asks before %s and does nothing on Cancel", async (tool, title, args) => {
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true, intervalMs: 60_000 } });
    destroy = () => unmount(instance);
    const wait = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); };
    await wait();
    if (tool === "party_block_guest") { await openPartyPermissions(target); await wait(); }
    const press = () => (tool === "party_end" ? target.querySelector<HTMLButtonElement>("[data-testid=party-end]")! : target.querySelector<HTMLButtonElement>(".party-guests button")!).click();
    const sent = () => h.calls.filter(([name]) => name === tool);
    press(); await wait();
    expect(confirmState.current).toMatchObject({ title, danger: true, cancelLabel: "Cancel" });
    expect(sent()).toEqual([]);
    answerConfirm(false); await wait();
    expect(sent()).toEqual([]);
    press(); await wait();
    answerConfirm(true); await wait();
    expect(sent()).toHaveLength(1);
    if (args) expect(sent()[0]![1]).toEqual(args);
  });
});

describe("Ending a party", () => {
  it("does not save the songs when the box is cleared", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const section = mount(PartySection, { target, props: { running: true, intervalMs: 60_000 } });
    const host = mount(ConfirmHost, { target });
    destroy = () => { unmount(section); unmount(host); };
    const wait = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); };
    await wait();
    target.querySelector<HTMLButtonElement>("[data-testid=party-end]")!.click(); await wait();
    const box = document.querySelector<HTMLInputElement>(".confirm-check input")!;
    expect(box.checked).toBe(true);
    expect(box.closest("label")!.textContent).toContain("Save the songs as a playlist");
    box.click(); await wait();
    expect(box.checked).toBe(false);
    [...document.querySelectorAll<HTMLButtonElement>("dialog button")].find((b) => b.textContent === "End party")!.click(); await wait();
    expect(h.calls).toContainEqual(["party_end", { arguments: { savePlaylist: false } }]);
  });
});

describe("PartySection playback capability", () => {
  it("reads saved permissions with sharing off without starting a party", async () => {
    h.active = false;
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: false, ensureSharing: async () => true } });
    destroy = () => unmount(instance);
    await tick();
    expect(target.querySelector('[data-testid="party-hat"]')).not.toBeNull();
    expect(h.calls.map(([command]) => command).sort()).toEqual(["get_guest_access", "get_party"]);
  });

  it.each([undefined, true, false])("offers Start when playback is not explicitly unavailable (%s)", async (engine) => {
    h.hostPlaybackEngine = engine;
    h.active = false;
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true } });
    destroy = () => unmount(instance);
    await tick();
    expect(Boolean(target.querySelector("[data-testid=party-start]"))).toBe(engine !== false);
    expect(target.textContent?.includes("Start a party on a device with playback.")).toBe(engine === false);
  });

  it("keeps active management when playback is explicitly unavailable", async () => {
    h.hostPlaybackEngine = false;
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PartySection, { target, props: { running: true } });
    destroy = () => unmount(instance);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await tick();
    expect(target.querySelector("[data-testid=party-qr]")).not.toBeNull();
    expect(target.querySelector("[data-testid=party-end]")).not.toBeNull();
    expect(target.textContent).not.toContain("Start a party on a device with playback.");
  });
});

it("defaults lone voting on, only shows it for votes and saves off", async () => {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(PartySection, { target, props: { running: true } });
  destroy = () => unmount(instance);
  await tick();
  await openPartyPermissions(target);
  await tick();
  const lone = () => target.querySelector<HTMLInputElement>("[data-testid=party-single-skip]");
  expect(lone()?.checked).toBe(true);
  lone()!.click();
  const mode = lone()!.closest("details")!.querySelector<HTMLButtonElement>('[aria-label^="Skip songs"]')!;
  for (const value of ["off", "direct", "vote"]) {
    await choose(mode, value);
    expect(lone()?.checked).toBe(value === "vote" ? false : undefined);
  }
  target.querySelector<HTMLButtonElement>("[data-testid=party-save]")!.click();
  await tick();
  expect(h.calls).toContainEqual(["set_party_settings", { arguments: { singleGuestSkip: false, skipMode: "vote" } }]);
});

it.each(["ended", "replaced"])("discards a dirty running draft when the party is %s", async change => {
  vi.useFakeTimers();
  try {
    h.partyId = "first";
    const instance = mount(PartySection, { target: document.body, props: { running: true, intervalMs: 1000 } });
    destroy = () => unmount(instance);
    await vi.advanceTimersByTimeAsync(10);
    document.querySelector<HTMLButtonElement>("#guest-permissions")!.click();
    await tick();
    const tabs = () => document.querySelectorAll<HTMLButtonElement>(".permission-tabs button");
    tabs()[2]!.click(); await tick();
    document.querySelector<HTMLInputElement>("#party-lyrics")!.click(); await tick();
    expect(tabs()[0]!.disabled).toBe(true);
    h.active = change !== "ended";
    h.partyId = "second";
    await vi.advanceTimersByTimeAsync(1100);
    for (const tab of [tabs()[0]!, tabs()[1]!]) {
      expect(tab.disabled).toBe(false);
      tab.click(); await tick();
      expect(tab.getAttribute("aria-pressed")).toBe("true");
    }
    expect(document.querySelector<HTMLInputElement>("#party-lyrics")!.checked).toBe(true);
  } finally { vi.useRealTimers(); }
});
