// @vitest-environment jsdom
// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { createRawSnippet } from "svelte";
import { beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AutotagSetup from "./AutotagSetup.svelte";
import SettingsDisclosure from "./SettingsDisclosure.svelte";
import SettingsNavigation from "./SettingsNavigation.svelte";
import { findSettings } from "./lib/settings-search";

it.each([
  ["party lyrics", "party-lyrics"], ["party artist pages", "party-catalog-pages"],
  ["Sync AI and setlist.fm keys", "sync-ai-key"],
  ["Trusted friend", "devices-sharing-title"], ["Sync connections", "devices-sharing-title"],
  ["Allow downloads and audio analysis", "assistant-permissions-settings"],
  ["Daily copies", "backup-settings"], ["Free first · AI fallback", "lyrics-translation-connection"],
  ["Soulseek file names", "ai-matching-setting"],
  ["Ask AI when a song isn't found", "ai-matching-setting"], ["Time lyrics on radio", "radio-lyrics-timing-setting"],
  ["Search suggestions", "search-suggestions-setting"], ["Use this server's Jellyfin key", "jellyfin-settings"],
])("keeps the old search phrase %s", (query, target) => {
  expect(findSettings(query, true).map(row => row.target)).toContain(target);
});

it("discloses online tagging and fingerprint sharing before enabling either", () => {
  const target = document.createElement("div");
  const instance = mount(AutotagSetup, { target });
  expect(target.querySelector("#autotag-title small")?.textContent).toBe("Looks up missing details online and writes them into downloaded files.");
  expect(target.querySelector("#autotag-shazam-setting small")?.textContent).toContain("sends an audio fingerprint to Shazam");
  unmount(instance);
});

it("labels troubleshooting clearly while preserving the advanced category", () => {
  const target = document.createElement("div");
  const onchange = vi.fn();
  const instance = mount(SettingsNavigation, { target, props: { active: "advanced", onchange } });
  const button = [...target.querySelectorAll("button")].find(item => item.textContent === "Troubleshooting")!;
  expect(button.getAttribute("aria-current")).toBe("page");
  button.click();
  expect(onchange).toHaveBeenCalledWith("advanced");
  unmount(instance);
});

it("lists categories in order with Connections lower and no separate Integrations", () => {
  const target = document.createElement("div");
  const onchange = vi.fn();
  const instance = mount(SettingsNavigation, { target, props: { active: "connections", onchange } });
  const buttons = [...target.querySelectorAll<HTMLButtonElement>(".settings-nav > button")];
  expect(buttons.map(button => button.textContent)).toEqual(["General", "Playback", "Library", "Downloads", "Connections", "Troubleshooting"]);
  expect(target.querySelector('[aria-current="page"]')?.textContent).toBe("Connections");
  buttons.find(button => button.textContent === "Connections")!.click();
  expect(onchange).toHaveBeenCalledWith("connections");
  unmount(instance);
});

it("finds settings that moved into Connections and Advanced sections", async () => {
  const { findSettings } = await import("./lib/settings-search");
  expect(findSettings("mcp", true).map(setting => setting.category)).toEqual(expect.arrayContaining(["connections"]));
  expect(findSettings("mcp", true).every(setting => setting.category === "connections")).toBe(true);
  expect(findSettings("music folder", true)[0]).toMatchObject({ category: "downloads", target: "music-directory-setting" });
  expect(findSettings("recording matching", true)).toEqual([expect.objectContaining({ category: "playback", target: "recording-matching" })]);
  expect(findSettings("preview delay", true)).toEqual([]);
  expect(findSettings("wait for preferred source", true)).toEqual([]);
  expect(findSettings("backup", false)).toEqual([]);
});

it.each([false, true])("finds online measurement only in Album mode (%s)", async albumMode => {
  const target = document.createElement("div");
  const onchange = vi.fn();
  const instance = mount(SettingsNavigation, { target, props: { active: "general", albumMode, onchange } });
  const input = target.querySelector("input")!;
  input.value = "Measure online songs";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await tick();
  expect(target.textContent?.includes("Measure online songs")).toBe(albumMode);
  if (albumMode) {
    target.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    expect(onchange).toHaveBeenCalledWith("playback", "loudness-online-setting");
  }
  unmount(instance);
});

it("marks Troubleshooting when YouTube support needs attention", () => {
  const target = document.createElement("div");
  const instance = mount(SettingsNavigation, { target, props: { active: "general", troubleshootingBadge: true, onchange: vi.fn() } });
  const button = [...target.querySelectorAll<HTMLButtonElement>(".settings-nav > button")].find(item => item.textContent === "Troubleshooting")!;
  expect(button.querySelector('[aria-label="update available"]')).not.toBeNull();
  expect([...target.querySelectorAll(".settings-nav > button")].filter(item => item.querySelector(".nav-badge"))).toHaveLength(1);
  unmount(instance);
});

beforeEach(() => localStorage.clear());
it("starts a settings section unfolded, remembers a fold, and preserves inputs across toggles", () => {
  const target = document.createElement("div");
  const children = createRawSnippet(() => ({
    render: () => '<label>Device name<input value="Original"></label>',
  }));
  const instance = mount(SettingsDisclosure, {
    target, props: { title: "Device settings", headingId: "device-settings-title", children },
  });
  const details = target.querySelector("details")!;
  const summary = details.querySelector("summary")!;
  const input = details.querySelector("input")!;
  expect(details.open).toBe(true);
  expect(summary.querySelector("h2")?.textContent).toBe("Device settings");
  input.value = "Edited";
  summary.click();
  expect(details.open).toBe(false);
  summary.click();
  expect(details.open).toBe(true);
  expect(input.value).toBe("Edited");
  unmount(instance);
});

it("phone: home is a list of categories with live summaries; a category opens as a titled page", () => {
  const target = document.createElement("div");
  const onchange = vi.fn();
  const home = mount(SettingsNavigation, { target, props: { active: "general", phone: true, home: true, summaries: { playback: "crossfade on, matching strict" }, troubleshootingBadge: true, onchange } });
  expect(target.querySelector("select")).toBeNull();
  const rows = [...target.querySelectorAll<HTMLButtonElement>(".settings-home-row")];
  expect(rows.map(row => row.querySelector(".settings-home-name")!.textContent)).toEqual(["General", "Playback", "Library", "Downloads", "Connections", "Troubleshooting"]);
  expect(rows[1]!.querySelector("small")!.textContent).toBe("crossfade on, matching strict");
  expect(rows[5]!.querySelector('[aria-label="update available"]')).not.toBeNull();
  rows[1]!.click();
  expect(onchange).toHaveBeenCalledWith("playback");
  unmount(home);
  const page = document.createElement("div");
  const open = mount(SettingsNavigation, { target: page, props: { active: "playback", phone: true, home: false, onchange } });
  expect(page.querySelector(".settings-page-header h2")!.textContent).toBe("Playback");
  expect(page.querySelector(".settings-search")).toBeNull();
  unmount(open);
});

it("names the audio quality levels and has no separate hi-res limit setting", async () => {
  const app = (await import("./App.svelte?raw")).default;
  for (const label of ['label:"Hi-res"', 'label:"Lossless (CD quality)"', 'label:"High"', 'label:"Data saver"']) expect(app).toContain(label);
  expect(app).not.toContain('label="Hi-res limit"');
  const { settingsSearchTargets } = await import("./lib/settings-search") as { settingsSearchTargets?: unknown };
  void settingsSearchTargets;
  const { findSettings } = await import("./lib/settings-search");
  expect(findSettings("hi-res limit", true).some(setting => setting.target === "hi-res-cap-setting")).toBe(false);
});

it("finds the radio recognition choices, and timed radio lyrics only where an engine plays", async () => {
  const { findSettings } = await import("./lib/settings-search");
  const found = (query: string, engine = true) => findSettings(query, true, false, true, true, engine).map(setting => setting.target);
  expect(found("check new song")).toContain("radio-check-seconds-setting");
  expect(found("shazam refuses")).toContain("recognition-pause-setting");
  expect(found("time lyrics radio")).toContain("radio-lyrics-timing-setting");
  expect(found("time lyrics radio", false)).not.toContain("radio-lyrics-timing-setting");
  const app = (await import("./App.svelte?raw")).default;
  for (const id of ["radio-check-seconds-setting", "recognition-pause-setting", "radio-lyrics-timing-setting"]) expect(app).toContain(`id="${id}"`);
});

describe("settings search results layout", () => {
  // jsdom does no layout, so the rules that keep long results in view are checked in the source.
  const style = readFileSync("src/SettingsNavigation.svelte", "utf8").split("<style>")[1];
  it("keeps one column no wider than the list and lets long labels wrap", () => {
    expect(style).toContain("grid-template-columns: minmax(0, 1fr);");
    expect(style).toMatch(/\.settings-search-results button \{[^}]*height: auto;[^}]*white-space: normal;/);
  });
  it("sizes the list by the window, and lets the phone page scroll instead", () => {
    expect(style).toContain("100dvh");
    expect(style).toContain(":global(.app-shell.phone) .settings-search-results { max-height: none; }");
  });
});
