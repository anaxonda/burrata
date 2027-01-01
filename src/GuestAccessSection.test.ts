// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const confirmMock = vi.hoisted(() => vi.fn());
vi.mock("./lib/confirm.svelte", () => ({ confirmDialog: confirmMock }));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let libraryAccessVersion: number | undefined;
let policy: unknown = null;
let guestPermissions: unknown = null;
let available = true;
let lanGuestLink: string | null = null;
let admission: { expiresAt: number | null; code: string | null } | null = null;
let resumeAfterRestart: boolean | undefined;
let denial: { code: string; message: string } | null = null;
let slowFirstRead = false;
let refusedTool = "";
let stationEligibilityAvailable = true;
let legacyStationSchema = false;
let collections: { id: string; name: string }[] = [{ id: "p1", name: "Road" }];
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: true }),
  call: async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    if (command === refusedTool) throw "OPERATION_FAILED: Restore in progress.";
    if (command === "get_guest_access" && denial) throw Object.assign(new Error(denial.message), { code: denial.code });
    if (command === "get_guest_access" && slowFirstRead) { slowFirstRead = false; await new Promise((r) => setTimeout(r, 30)); }
    if (command === "get_guest_access") return { libraryAccessVersion, policy, admission, ...(resumeAfterRestart !== undefined ? { resumeAfterRestart } : {}), link: available ? "https://burrata.example/#guest" : null, qrSvg: "<svg></svg>", lanGuestLink, lanGuestQrSvg: lanGuestLink ? '<svg aria-label="Local guest QR"></svg>' : null, guests: [{ id: "g1", name: "guest-ab", expiresAt: null, permissions: guestPermissions }] };
    if (command === "set_guest_access" && !args?.guestId) {
      policy = args?.permissions;
      if (Object.prototype.hasOwnProperty.call(args, "resumeAfterRestart")) resumeAfterRestart = args?.resumeAfterRestart as boolean;
      if (args?.admission === "start") admission = { expiresAt: null, code: null };
      if (args?.admission === "stop") admission = null;
    }
    if (command === "list_radio_stations" && legacyStationSchema) throw Object.assign(new Error("Unknown argument"), { code: "INVALID_ARGUMENT" });
    if (command === "get_radio_stations") return [{ id: "main", name: "Main Mix" }];
    if (command === "list_radio_stations") return stationEligibilityAvailable
      ? { shareability: true, stations: [
        { id: "main", name: "Main Mix", shareable: true },
        { id: "private", name: "Private station", shareable: false },
        { id: "unverified", name: "Unverified station", shareable: false },
      ] }
      : { stations: [{ id: "main", name: "Main Mix" }] };
    if (command === "list_collections") return collections;
    return {};
  },
}));
import GuestAccessSection from "./GuestAccessSection.svelte";

let instance: unknown;
afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; calls.length = 0; libraryAccessVersion = undefined; policy = null; guestPermissions = null; admission = null; resumeAfterRestart = undefined; available = true; lanGuestLink = null; denial = null; refusedTool = ""; stationEligibilityAvailable = true; legacyStationSchema = false; slowFirstRead = false; collections = [{ id: "p1", name: "Road" }]; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
async function render(props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(GuestAccessSection, { target, props });
  await settle();
}
const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);

describe("GuestAccessSection", () => {
  it("shows a read-only note, not an error, when this device may not manage guests", async () => {
    denial = { code: "REMOTE_FORBIDDEN", message: "REMOTE_FORBIDDEN: remote manage is off on this server" };
    await render({ running: true });
    expect(byId("guest-read-only")?.textContent).toContain("remote manage is off on this server");
    expect(byId("guest-read-only")?.textContent).not.toContain("REMOTE_FORBIDDEN");
    expect(byId("guest-start")).toBeNull();
    expect(byId("guest-permissions")).toBeNull();
  });

  it("does not tell an owner-paired browser to pair as an owner", async () => {
    denial = { code: "NOT_ALLOWED_FOR_THIS_DEVICE", message: "This device is not allowed to change that on the server." };
    await render({ running: true });
    expect(byId("guest-read-only")?.textContent?.trim()).toBe("Guest access can only be changed on the server itself, or from a device it lets manage it.");
    expect(document.querySelector<HTMLElement>(".guest-summary")?.hidden).toBe(true);
    expect(byId("guest-permissions")).toBeNull();
  });

  it("shows the window refusal in Permissions and clears it after retry", async () => {
    refusedTool = "get_guest_access";
    await render({ running: false });
    byId("guest-permissions")!.click();
    await settle();
    expect(document.querySelector("dialog")?.textContent).toContain("Could not load guest permissions: Restore in progress.");
    refusedTool = "";
    Array.from(document.querySelectorAll<HTMLButtonElement>("dialog button")).find(button => button.textContent?.trim() === "Try again")!.click();
    await settle();
    expect(byId("guest-access")).not.toBeNull();
    expect(document.body.textContent).not.toContain("Restore in progress.");
  });

  it("shows the window refusal when saving guest defaults", async () => {
    refusedTool = "set_guest_access";
    await render({ running: false });
    byId("guest-permissions")!.click();
    await settle();
    byId("guest-preset-listen")!.click();
    await settle();
    byId("guest-defaults-save")!.click();
    await settle();
    expect(document.querySelector("dialog [role=alert]")?.textContent).toBe("Restore in progress.");
  });

  it("shows the window refusal when removing a guest", async () => {
    refusedTool = "revoke_paired_device";
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    byId("guest-remove")!.click();
    await settle();
    expect(document.querySelector("dialog [role=alert]")?.textContent).toBe("Restore in progress.");
  });

  it("names the failing step when the read fails for another reason", async () => {
    denial = { code: "FAILED", message: "OPERATION_FAILED: The Burrata server answered HTTP 502." };
    await render({ running: true });
    expect(byId("guest-read-only")).toBeNull();
    byId("guest-start")!.click();
    await settle();
    expect(document.body.textContent).toContain("Could not load guest permissions: The Burrata server answered HTTP 502.");
    expect(document.body.textContent).not.toContain("502..");
  });

  it("does not report a failure when a newer read overtakes the invitation's read", async () => {
    await render({ running: true });
    calls.length = 0;
    slowFirstRead = true;
    byId("guest-start")!.click();
    await settle();
    await new Promise((r) => setTimeout(r, 60));
    await settle();
    expect(document.body.textContent).not.toContain("Could not load guest permissions");
  });

  const libraryGroup = (parent = "guest-defaults") => [...byId(parent)!.querySelectorAll("details")]
    .find(group => group.querySelector("summary")?.textContent?.includes("Library and search"))!;
  const source = (label: string, parent?: string) => [...libraryGroup(parent).querySelectorAll("label")]
    .find(row => row.textContent?.trim() === label)!.querySelector("input")!;
  const choose = async (parent?: string) => {
    libraryGroup(parent).querySelector<HTMLButtonElement>('[aria-label="Choose playlists: Share playlists"]')!.click();
    await settle();
  };
  const writes = () => calls.filter(call => call.command === "set_guest_access").map(call => call.args);
  const none = { mode: "none", playlists: [] };

  it("starts admission and shows the LAN QR without waiting for a TLS address", async () => {
    available = false;
    lanGuestLink = "http://192.168.20.225:8788/#guest";
    await render({ running: true, addressPending: true });
    expect(writes()).toEqual([]);
    byId("guest-start")!.click();
    await settle();
    expect(writes()).toMatchObject([{ admission: "start" }]);
    const dialog = document.querySelector('dialog[aria-label="Guest QR & link"]')!;
    expect(dialog.querySelector('a')?.getAttribute("href")).toBe(lanGuestLink);
    expect(dialog.querySelector('[aria-label="Local guest QR"]')).not.toBeNull();
    expect(dialog.textContent).not.toContain("Preparing guest link");
  });

  it("keeps the legacy scope editor on an older host", async () => {
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    expect(libraryGroup().textContent).toContain("Your library");
    expect(libraryGroup().textContent).not.toContain("Jellyfin");
    expect(byId("guest-defaults")!.textContent).not.toContain("Keep guest access open after restart");
    const select = libraryGroup().querySelector("select")!;
    select.value = "all";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[0]?.permissions).toMatchObject({ library: { mode: "all" } });
    expect(writes()[0]?.permissions).not.toHaveProperty("libraryAccess");
  });

  it.each(["listen", "friend"])("tracks the %s preset through legacy library edits", async (name) => {
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    const preset = byId("guest-preset-" + name)!;
    preset.click();
    await settle();
    const select = libraryGroup().querySelector("select")!;
    expect(select.value).toBe("all");
    expect(preset.getAttribute("aria-pressed")).toBe("true");
    select.value = "none";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(preset.getAttribute("aria-pressed")).toBe("false");
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[0]?.permissions).toMatchObject({ library: none });
    expect(writes()[0]?.permissions).not.toHaveProperty("libraryAccess");
  });

  it("summarises hundreds of playlists and shares only what is ticked in the searchable picker", async () => {
    libraryAccessVersion = 1;
    collections = Array.from({ length: 120 }, (_, i) => ({ id: `p${i}`, name: `Playlist ${i}` }));
    policy = { library: { mode: "none", playlists: [] }, libraryAccess: { savedLibrary: false, jellyfin: false, subsonic: false, playlists: { mode: "selected", playlists: ["p7", "gone"] } } };
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    expect(libraryGroup().textContent).toContain("1 of 120 shared");
    expect(libraryGroup().querySelectorAll('input[type="checkbox"]')).toHaveLength(4);
    await choose();
    const picker = () => libraryGroup().querySelector<HTMLElement>('[data-testid="playlist-picker"]')!;
    const chips = () => [...picker().querySelectorAll<HTMLButtonElement>(".playlist-chosen button")];
    expect(chips().map((chip) => chip.getAttribute("aria-label"))).toEqual(["Remove Playlist 7", "Remove Deleted playlist"]);
    const search = picker().querySelector<HTMLInputElement>('input[type="search"]')!;
    search.value = "playlist 11";
    search.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    const rows = () => [...picker().querySelectorAll<HTMLInputElement>(".playlist-options input")];
    expect(rows()).toHaveLength(11);
    expect(rows().some((row) => row.checked)).toBe(false);
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    search.dispatchEvent(escape);
    await settle();
    expect(escape.defaultPrevented).toBe(true);
    expect(rows()).toHaveLength(120);
    rows()[3].click();
    await settle();
    chips()[0].click();
    await settle();
    expect(writes()).toEqual([]);
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()).toMatchObject([{ permissions: { libraryAccess: { playlists: { mode: "selected", playlists: ["gone", "p3"] } } } }]);
  });

  it("starts with media servers on and combines one media server with selected playlists independently", async () => {
    libraryAccessVersion = 1;
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    expect(libraryGroup().open).toBe(false);
    // New guests start with the media-server libraries on and none of the saved library or playlists.
    expect(source("Jellyfin").checked).toBe(true);
    expect(source("Saved music").checked).toBe(false);
    const select = libraryGroup().querySelector("select")!;
    expect(select.value).toBe("none");
    select.value = "selected";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    await choose();
    source("Road").click();
    await settle();
    expect(libraryGroup().querySelector("summary")?.textContent).toContain("Jellyfin · Subsonic · Road");
    expect(writes()).toEqual([]);
    byId("guest-defaults-save")!.click();
    await settle();
    const libraryAccess = { savedLibrary: false, jellyfin: true, subsonic: true, playlists: { mode: "selected", playlists: ["p1"] } };
    expect(writes()).toMatchObject([{ permissions: { library: none, libraryAccess, editPlaylists: none, searchOnline: true, browserPlaylists: true } }]);
    expect(document.querySelector(".guest-summary")?.textContent).toContain("Jellyfin · Subsonic · Road");
    byId("guest-start")!.click();
    await settle();
    expect(writes()[1]).toMatchObject({ admission: "start", permissions: { library: none, libraryAccess } });
  });

  it("projects existing scopes without writing until a source changes, including per-guest overrides", async () => {
    libraryAccessVersion = 1;
    policy = { library: { mode: "all", playlists: [] } };
    const selected = { mode: "selected", playlists: ["p1"] };
    guestPermissions = { library: selected };
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    expect(source("Saved music").checked).toBe(true);
    expect(source("Jellyfin").checked).toBe(false);
    expect(libraryGroup().querySelector("select")?.value).toBe("all");
    byId("guest-edit")!.click();
    await settle();
    expect(source("Saved music", "guest-list").checked).toBe(false);
    await choose("guest-list");
    expect(source("Road", "guest-list").checked).toBe(true);
    expect(writes()).toEqual([]);
    source("Subsonic", "guest-list").click();
    await settle();
    expect(writes()).toMatchObject([{ guestId: "g1", permissions: { library: none,
      libraryAccess: { savedLibrary: false, jellyfin: false, subsonic: true, playlists: selected } } }]);
  });

  it("defaults party starting off and saves the grant separately for new and connected guests", async () => {
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    const control = (parent: HTMLElement) => [...parent.querySelectorAll("label")]
      .find((label) => label.textContent?.includes("Can start a Party"))!.querySelector<HTMLInputElement>("input")!;
    const defaults = byId("guest-defaults")!;
    expect(defaults.querySelectorAll("details[open]")).toHaveLength(0);
    expect(defaults.querySelectorAll("summary small")).toHaveLength(6);
    expect(control(defaults).checked).toBe(false);
    control(defaults).click();
    await tick();
    expect(calls.some((call) => call.command === "set_guest_access")).toBe(false);
    byId("guest-defaults-save")!.click();
    await settle();
    expect(calls.filter((call) => call.command === "set_guest_access")).toMatchObject([
      { args: { permissions: { canStartParty: true } } },
    ]);
    byId("guest-permissions")!.click();
    await settle();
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

  it("defaults matching on for old guests and lets the host override it separately", async () => {
    guestPermissions = { searchOnline: true };
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    const toggle = (where: string) => [...byId(where)!.querySelectorAll("label")]
      .find(label => label.textContent?.includes("Use AI to find songs"))!.querySelector("input")!;
    expect(toggle("guest-defaults").checked).toBe(true);
    expect(document.querySelector("#guest-ai-limit")?.textContent).toContain("No limit");
    byId("guest-edit")!.click();
    await settle();
    expect(toggle("guest-list").checked).toBe(true);
    toggle("guest-list").click();
    await settle();
    expect(writes()[0]).toMatchObject({ guestId: "g1", permissions: { aiMatching: false } });
    expect(toggle("guest-defaults").checked).toBe(true);
  });

  it("preserves existing unavailable station grants and blocks new unverified choices", async () => {
    policy = { radioStations: { mode: "selected", stations: ["private"] } };
    refusedTool = "list_radio_stations";
    await render({ running: false });
    expect(calls.some(call => call.command === "list_radio_stations")).toBe(false);
    byId("guest-permissions")!.click();
    await settle();
    document.querySelector<HTMLButtonElement>('[aria-label="Choose stations: Your radio stations"]')!.click();
    await settle();
    expect(document.body.textContent).toContain("Could not check which stations can be shared.");
    expect(document.querySelectorAll(".playlist-options input")).toHaveLength(0);
    expect(writes()).toEqual([]);

    refusedTool = "";
    [...document.querySelectorAll<HTMLButtonElement>("button")]
      .find(button => button.textContent?.trim() === "Try again")!.click();
    await settle();
    const station = (name: string) => [...document.querySelectorAll(".playlist-options label")]
      .find(label => label.textContent?.includes(name))!.querySelector("input")!;
    expect(station("Private station").checked).toBe(true);
    expect(station("Unverified station").disabled).toBe(true);
    expect(writes()).toEqual([]);
    station("Main Mix").click();
    await settle();
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[0]?.permissions).toMatchObject({
      radioStations: { mode: "selected", stations: ["private", "main"] },
    });
  });

  it.each([false, true])("offers unverified station choices to paired managers and older hosts (legacy schema: %s)", async legacy => {
    stationEligibilityAvailable = false;
    legacyStationSchema = legacy;
    policy = { radioStations: { mode: "selected", stations: ["private"] } };
    await render({ running: false });
    byId("guest-permissions")!.click();
    await settle();
    document.querySelector<HTMLButtonElement>('[aria-label="Choose stations: Your radio stations"]')!.click();
    await settle();
    const row = document.querySelector(".playlist-options label")!;
    expect(row.textContent).toContain("Main Mix");
    expect(row.textContent).toContain("Guest availability unverified");
    expect(row.querySelector("input")?.disabled).toBe(false);
    expect(writes()).toEqual([]);
    expect(calls.some(call => call.command === "get_radio_stations")).toBe(legacy);
  });

  it("saves the chosen station, removal grant and server conversion limit", async () => {
    await render({running:true});
    byId("guest-permissions")!.click();
    await settle();
    expect(document.body.textContent).toContain("Custom, changed, private and signed links are hidden.");
    const select = [...document.querySelectorAll("select")].find(s=>s.closest("label")?.textContent?.includes("Your radio stations"))!;
    select.value="selected";
    select.dispatchEvent(new Event("change",{bubbles:true}));
    await settle();
    document.querySelector<HTMLButtonElement>('[aria-label="Choose stations: Your radio stations"]')!.click();
    await settle();
    document.querySelector<HTMLInputElement>(".playlist-options input")!.click();
    await settle();
    [...document.querySelectorAll("label")].find(l=>l.textContent?.trim()==="Remove songs")!.querySelector("input")!.click();
    document.querySelector<HTMLButtonElement>("#guest-conversions")!.click();
    await settle();
    [...document.querySelectorAll("button")].find(b=>b.textContent?.includes("Custom…"))!.click();
    await settle();
    const field=document.querySelector<HTMLInputElement>('input[aria-label="Songs converted at once for guests"]')!;
    field.value="1";
    field.dispatchEvent(new Event("change",{bubbles:true}));
    await settle();
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[0]?.permissions).toMatchObject({radioStations:{mode:"selected",stations:["main"]},removeSongs:true,guestConversions:1});
  });
  it("keeps a typed shared daily limit when choosing a preset", async () => {
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    document.querySelector<HTMLButtonElement>("#guest-ai-limit")!.click();
    await settle();
    const option = [...document.querySelectorAll("button")].find(b => b.textContent?.includes("Custom…"))!;
    option.click();
    await settle();
    const field = document.querySelector<HTMLInputElement>('input[aria-label="Most AI requests a day"]')!;
    field.value = "17";
    field.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    byId("guest-preset-listen")!.click();
    await settle();
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[0]?.permissions).toMatchObject({ aiMatching: true, dailyAiRequests: 17 });
  });

  it("keeps the guest editor folded while sharing is off", async () => {
    await render({ running: false });
    expect(byId("guest-access")).toBeNull();
  });

  it("does not turn on network visibility when opening the guest QR dialog", async () => {
    const ensureSharing = vi.fn(async () => true);
    await render({ running: false, showLink: true, ensureSharing });
    expect(document.querySelector("#guest-link-title")?.textContent).toBe("Guest QR & link");
    expect(ensureSharing).not.toHaveBeenCalled();
  });

  it("offers Listen only and Downloads, playlists and parties presets that keep the link duration and code", async () => {
    libraryAccessVersion = 1;
    const listen = {
      library: { mode: "none", playlists: [] }, searchOnline: false, playback: "none",
      libraryAccess: { savedLibrary: true, jellyfin: true, subsonic: true, playlists: { mode: "all", playlists: [] } },
      browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false,
      editPlaylists: { mode: "none", playlists: [] }, saveToDevice: false, downloadOnServer: false,
      spotify: "matching", connectedServices: true, removeSongs: false, youtube: "off", duration: "oneHour", requireCode: true, canStartParty: false, beats: true, aiMatching: true,
    };
    policy = { ...listen, saveToDevice: true };
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    expect(byId("guest-preset-listen")!.getAttribute("aria-pressed")).toBe("false");
    expect(byId("guest-preset-friend")!.getAttribute("aria-pressed")).toBe("false");
    byId("guest-preset-friend")!.click();
    await settle();
    expect(byId("guest-preset-friend")!.getAttribute("aria-pressed")).toBe("true");
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[0]?.permissions).toEqual({ ...listen, radioStations:{mode:"all",stations:[]}, searchOnline: true, browserPlaylists: true, savePlaylistsOnServer: true, canStartParty: true, saveToDevice: true });
    byId("guest-permissions")!.click();
    await settle();
    byId("guest-preset-listen")!.click();
    await settle();
    expect(byId("guest-preset-listen")!.getAttribute("aria-pressed")).toBe("true");
    byId("guest-defaults-save")!.click();
    await settle();
    expect(writes()[writes().length - 1]?.permissions).toEqual(listen);
  });

  it("starts with the new-guest default on the explicit QR action and reuses an active link without extending it", async () => {
    await render({ running: true });
    expect(calls.some((c) => c.command === "set_guest_access")).toBe(false);
    byId("guest-start")!.click();
    await settle();
    const set = calls.find((c) => c.command === "set_guest_access");
    expect(set?.args).toMatchObject({ admission: "start", permissions: { duration: "today", requireCode: false, searchOnline: true, browserPlaylists: true, playback: "none", library: { mode: "none" }, spotify: "matching", connectedServices: true, removeSongs: false, youtube: "off", savePlaylistsOnServer: false, canStartParty: false } });
    expect(document.querySelector("dialog .guest-qr svg")).not.toBeNull();
    expect(document.querySelector("dialog a")?.textContent).toBe("https://burrata.example/#guest");
    expect(document.querySelector("dialog")?.textContent).toContain("Copy link");
    expect(document.querySelector("dialog select")).toBeNull();
    document.querySelector<HTMLButtonElement>('dialog [aria-label="Close"]')!.click();
    await settle();
    byId("guest-start")!.click();
    await settle();
    expect(calls.filter((c) => c.command === "set_guest_access")).toHaveLength(1);
    document.querySelector<HTMLButtonElement>("dialog .danger")!.click();
    await settle();
    expect(document.querySelector("dialog a")?.textContent).toBe("https://burrata.example/#guest");
    expect(document.querySelector("dialog")?.textContent).toContain("Access is off");
    expect(admission).toBeNull();
  });

  it("uses saved settings without inheriting legacy playback or starting a Party", async () => {
    const library = { mode: "selected", playlists: ["p1"] };
    policy = { library, searchOnline: true, playback: "full", duration: "oneHour", requireCode: true, canStartParty: true };
    await render({ running: true });
    byId("guest-start")!.click();
    await settle();
    expect(calls.filter(c => c.command === "set_guest_access")).toMatchObject([
      { args: { admission: "start", permissions: { library, searchOnline: true, playback: "none", duration: "oneHour", requireCode: true, canStartParty: true } } },
    ]);
    expect(calls.some(c => c.command === "party_start")).toBe(false);
  });

  it("does not admit guests when the host has no address", async () => {
    available = false;
    await render({ running: true });
    byId("guest-start")!.click();
    await settle();
    expect(document.querySelector("dialog")?.textContent).toContain("No guest address");
    expect(calls.some(c => c.command === "set_guest_access")).toBe(false);
  });

  it("saves new guest defaults without restarting admission or disconnecting current guests", async () => {
    const deadline = Math.floor(Date.now() / 1000) + 3600;
    admission = { expiresAt: deadline, code: null };
    await render({ running: true });
    byId("guest-permissions")!.click();
    await settle();
    byId("guest-defaults")!.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    await settle();
    const duration = byId("guest-defaults")!.querySelector("select")!;
    duration.value = "untilStopped";
    duration.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(byId("guest-defaults-save")?.textContent).toBe("Save");
    expect(document.querySelector("dialog footer")?.textContent).toContain("The link keeps its deadline");
    expect(calls.filter(c => c.command === "set_guest_access")).toHaveLength(0);
    byId("guest-defaults-save")!.click();
    await settle();
    expect(calls.filter(c => c.command === "set_guest_access")).toMatchObject([
      { args: { permissions: { requireCode: true, duration: "untilStopped" } } },
    ]);
    const write = calls.find(c => c.command === "set_guest_access")!;
    expect(write.args).not.toHaveProperty("admission");
    expect(write.args).not.toHaveProperty("guestId");
    expect(admission.expiresAt).toBe(deadline);
    expect(document.querySelector(".guest-summary")?.textContent).not.toContain("Until stopped");
    byId("guest-start")!.click();
    await settle();
    expect(document.querySelector("dialog .danger")?.textContent).toBe("Stop guest access");
    expect(calls.filter(c => c.command === "set_guest_access")).toHaveLength(1);
  });

  it("saves the restart switch at once, apart from the permissions form, and keeps it on stop", async () => {
    admission = { expiresAt: null, code: null };
    resumeAfterRestart = false;
    await render({ running: true });
    const restart = () => byId("guest-resume") as HTMLInputElement;
    expect(restart().checked).toBe(false);
    restart().click();
    await settle();
    expect(writes()).toHaveLength(1);
    expect(writes()[0]).toMatchObject({ resumeAfterRestart: true, permissions: null });
    expect(writes()[0]).not.toHaveProperty("admission");
    expect(resumeAfterRestart).toBe(true);
    byId("guest-permissions")!.click();
    await settle();
    expect(byId("guest-defaults")!.textContent).not.toContain("Keep guest access open after restart");
    [...document.querySelectorAll<HTMLButtonElement>("dialog footer button")]
      .find((button) => button.textContent?.trim() === "Cancel")!.click();
    await settle();

    byId("guest-start")!.click();
    await settle();
    expect(writes()).toHaveLength(1);
    document.querySelector<HTMLButtonElement>('dialog button.danger')!.click();
    await settle();
    expect(admission).toBeNull();
    expect(writes()).toHaveLength(2);
    expect(writes()[1]).toHaveProperty("admission", "stop");
    expect(writes()[1]).not.toHaveProperty("resumeAfterRestart");
    expect(resumeAfterRestart).toBe(true);

    [...document.querySelectorAll<HTMLButtonElement>('dialog button')]
      .find((button) => button.textContent?.trim() === "Allow guests")!.click();
    await settle();
    expect(writes()).toHaveLength(3);
    expect(writes()[2]).toHaveProperty("admission", "start");
    expect(writes()[2]).not.toHaveProperty("resumeAfterRestart");
    expect(resumeAfterRestart).toBe(true);

    [...document.querySelectorAll<HTMLButtonElement>('dialog button')]
      .find((button) => button.textContent?.trim() === "Done")!.click();
    await settle();
    byId("guest-permissions")!.click();
    await settle();
    expect(restart().checked).toBe(true);
    byId("guest-edit")!.click();
    await settle();
    const party = [...byId("guest-list")!.querySelectorAll("label")]
      .find((label) => label.textContent?.includes("Can start a Party"))!.querySelector<HTMLInputElement>("input")!;
    party.click();
    await settle();
    const guestWrites = writes();
    const guestWrite = guestWrites[guestWrites.length - 1]!;
    expect(guestWrite).toHaveProperty("guestId", "g1");
    expect(guestWrite).not.toHaveProperty("resumeAfterRestart");
  });

  it("can edit offline defaults without starting sharing and cancel changes", async () => {
    const ensureSharing = vi.fn();
    await render({ running: false, ensureSharing });
    byId("guest-permissions")!.click();
    await settle();
    const code = () => byId("guest-defaults")!.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    code().click();
    await settle();
    expect(code().checked).toBe(true);
    document.querySelector<HTMLButtonElement>('dialog [aria-label="Close"]')!.click();
    await settle();
    byId("guest-permissions")!.click();
    await settle();
    expect(code().checked).toBe(false);
    expect(ensureSharing).not.toHaveBeenCalled();
    expect(calls.some(c => c.command === "set_guest_access")).toBe(false);
  });

  it("saves guest defaults from settings without changing existing guest overrides", async () => {
    policy = { duration: "oneHour", requireCode: true, searchOnline: true };
    guestPermissions = { duration: "today", requireCode: false, searchOnline: false, playback: "none" };
    await render({ running: true });
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    byId("guest-permissions")!.click();
    await settle();
    const defaults = byId("guest-defaults")!;
    expect(defaults.querySelector("summary")?.textContent).toContain("1 hour");
    expect(defaults.querySelector("summary")?.textContent).toContain("Code required");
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
    byId("guest-permissions")!.click();
    await settle();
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
    expect(Array.from(document.querySelectorAll("button")).some((button) => button.textContent?.includes("Guest QR"))).toBe(true);
    byId("guest-permissions")!.click();
    await settle();
    const confirm = confirmMock; confirm.mockReset(); confirm.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    try {
      byId("guest-keep")!.click();
      await settle();
      expect(calls.some((c) => c.command === "give_guest_lasting_access")).toBe(false);
      byId("guest-keep")!.click();
      expect(confirm).toHaveBeenCalledTimes(2);
    } finally { confirm.mockReset(); }
    await settle();
    expect(calls.some((c) => c.command === "give_guest_lasting_access")).toBe(true);
    byId("guest-remove")!.click();
    await settle();
    expect(calls.some((c) => c.command === "revoke_paired_device" && c.args?.deviceId === "g1")).toBe(true);
    expect(byId("guest-access")!.textContent).toContain("Guest access off");
  });
});

it("switches between guest and party in one editor and omits a saved Liked Songs selection", async () => {
  libraryAccessVersion = 1;
  policy = { library: { mode: "selected", playlists: ["favorites"] } };
  await render({ running: true, party: { active: true, settings: { queueLimit: 3, skipMode: "vote" } } });
  byId("guest-permissions")!.click();
  await settle();
  expect(byId("guest-defaults")!.textContent).not.toContain("Deleted playlist");
  const sheet = document.querySelector("dialog")!;
  sheet.querySelectorAll<HTMLButtonElement>(".permission-tabs button")[1]!.click();
  await settle();
  expect(document.querySelector("dialog")).toBe(sheet);
  expect(byId("party-panel")).not.toBeNull();
  expect(byId("guest-defaults")).toBeNull();
  expect(calls.some(c => c.command === "set_guest_access" || c.command === "set_party_settings")).toBe(false);
});

it.each([false, true])("saves only the chosen permission scope (running %s)", async running => {
  await render({ running: true, party: { active: true, partyId: "p", defaults: { queueLimit: 4, lyrics: true }, settings: { queueLimit: 8, lyrics: false } } });
  byId("guest-permissions")!.click(); await settle();
  const tabs = [...document.querySelectorAll<HTMLButtonElement>(".permission-tabs button")];
  expect(tabs.map(tab => tab.textContent)).toEqual(["Guests", "Party defaults", "Running party"]);
  tabs[running ? 2 : 1]!.click(); await settle();
  const lyrics = document.querySelector<HTMLInputElement>("#party-lyrics")!;
  expect(lyrics.checked).toBe(!running);
  expect(calls.filter(c => c.command === "list_collections")).toHaveLength(1);
  lyrics.click(); await settle();
  expect(tabs[running ? 1 : 2]!.disabled).toBe(true);
  byId("party-save")!.click(); await settle();
  expect(calls.filter(c => c.command.startsWith("set_"))).toEqual([{
    command: "set_party_settings", args: { arguments: running ? { partyId: "p", lyrics: true } : { defaultsOnly: true, lyrics: false } },
  }]);
});
