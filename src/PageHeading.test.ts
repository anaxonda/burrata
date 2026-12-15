// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import PageHeading from "./PageHeading.svelte";

describe("shell heading beside a detail banner", () => {
  it.each(["Example Artist", "Example Album", "Example Radio"])("collapses a repeated %s but keeps the accessible page heading", async name => {
    const instance = mount(PageHeading, { target: document.body, props: { name, bannerName: name } });
    const heading = document.querySelector("h1")!;
    expect(heading.textContent).toBe(name);
    expect(heading.parentElement?.classList.contains("sr-only")).toBe(true);
    expect(heading.closest('[aria-hidden="true"]')).toBeNull();
    expect(document.querySelector(".eyebrow")).toBeNull();
    await unmount(instance);
  });
  it.each([
    ["Artist", "Example Artist"], ["Album", "Example Album"], ["Library", "Example Artist"],
    ["Library", null], ["Search", null], ["Settings", null], ["Queue", "Example Artist"],
    ["AC/DC", "ACDC"], ["Beyoncé", "Beyonce"], ["Artist", ""],
  ] as const)("preserves distinct context %s alongside %s", async (name, bannerName) => {
    const instance = mount(PageHeading, { target: document.body, props: { name, bannerName } });
    expect(document.querySelector("h1")?.parentElement?.classList.contains("sr-only")).toBe(false);
    expect(document.querySelector(".eyebrow")).not.toBeNull();
    await unmount(instance);
  });
});
