// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { createRawSnippet } from "svelte";
import { expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SettingsDisclosure from "./SettingsDisclosure.svelte";
import SettingsNavigation from "./SettingsNavigation.svelte";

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

it("shows Integrations as its own category", () => {
  const target = document.createElement("div");
  const onchange = vi.fn();
  const instance = mount(SettingsNavigation, { target, props: { active: "integrations", onchange } });
  const buttons = [...target.querySelectorAll<HTMLButtonElement>(".settings-nav > button")];
  expect(buttons.map(button => button.textContent)).toEqual(["Connections", "General", "Playback", "Library", "Downloads", "Integrations", "Troubleshooting"]);
  expect(target.querySelector('[aria-current="page"]')?.textContent).toBe("Integrations");
  buttons.find(button => button.textContent === "Connections")!.click();
  expect(onchange).toHaveBeenCalledWith("connections");
  unmount(instance);
});

it("finds settings that moved into Integrations and Advanced sections", async () => {
  const { findSettings } = await import("./lib/settings-search");
  expect(findSettings("mcp", true).map(setting => setting.category)).toEqual(expect.arrayContaining(["integrations"]));
  expect(findSettings("mcp", true).every(setting => setting.category === "integrations")).toBe(true);
  expect(findSettings("music folder", true)[0]).toMatchObject({ category: "downloads", target: "music-directory-setting" });
  expect(findSettings("recording matching", true)).toEqual([expect.objectContaining({ category: "playback", target: "recording-matching" })]);
  expect(findSettings("preview delay", true)).toEqual([]);
  expect(findSettings("wait for preferred source", true)).toEqual([]);
  expect(findSettings("backup", false)).toEqual([]);
});

it("marks Troubleshooting when YouTube support needs attention", () => {
  const target = document.createElement("div");
  const instance = mount(SettingsNavigation, { target, props: { active: "general", troubleshootingBadge: true, onchange: vi.fn() } });
  const button = [...target.querySelectorAll<HTMLButtonElement>(".settings-nav > button")].find(item => item.textContent === "Troubleshooting")!;
  expect(button.querySelector('[aria-label="update available"]')).not.toBeNull();
  expect([...target.querySelectorAll(".settings-nav > button")].filter(item => item.querySelector(".nav-badge"))).toHaveLength(1);
  unmount(instance);
});

it("keeps a settings section closed initially and preserves inputs across toggles", () => {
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
  expect(details.open).toBe(false);
  expect(summary.querySelector("h2")?.textContent).toBe("Device settings");
  summary.click();
  expect(details.open).toBe(true);
  input.value = "Edited";
  summary.click();
  expect(details.open).toBe(false);
  summary.click();
  expect(details.open).toBe(true);
  expect(input.value).toBe("Edited");
  unmount(instance);
});

it("phone: home is a list of categories with live summaries; a category opens as a page with a back arrow", () => {
  const target = document.createElement("div");
  const onchange = vi.fn(), onback = vi.fn();
  const home = mount(SettingsNavigation, { target, props: { active: "general", phone: true, home: true, summaries: { playback: "crossfade on, matching strict" }, troubleshootingBadge: true, onchange } });
  expect(target.querySelector("select")).toBeNull();
  const rows = [...target.querySelectorAll<HTMLButtonElement>(".settings-home-row")];
  expect(rows.map(row => row.querySelector(".settings-home-name")!.textContent)).toEqual(["Connections", "General", "Playback", "Library", "Downloads", "Integrations", "Troubleshooting"]);
  expect(rows[2]!.querySelector("small")!.textContent).toBe("crossfade on, matching strict");
  expect(rows[6]!.querySelector('[aria-label="update available"]')).not.toBeNull();
  rows[2]!.click();
  expect(onchange).toHaveBeenCalledWith("playback");
  unmount(home);
  const page = document.createElement("div");
  const open = mount(SettingsNavigation, { target: page, props: { active: "playback", phone: true, home: false, onback, onchange } });
  expect(page.querySelector(".settings-page-header h2")!.textContent).toBe("Playback");
  expect(page.querySelector(".settings-search")).toBeNull();
  page.querySelector<HTMLButtonElement>('[aria-label="Back to Settings"]')!.click();
  expect(onback).toHaveBeenCalled();
  unmount(open);
});
