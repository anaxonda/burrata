// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import DownloadWhereSource from "./DownloadWhereSource.svelte";
import { linkedSteps, preferredSource, rememberSource } from "./lib/download-link.svelte";

describe("Download sheet: where and source", () => {
  it("names the linked server, offers every source and reports the choice", async () => {
    const target = document.createElement("div"); document.body.append(target);
    const component = mount(DownloadWhereSource, { target, props: { destination: "device", source: "best", serverName: "junco" } });
    await tick();
    const labels = [...target.querySelectorAll("fieldset label")].map(l => l.textContent?.trim());
    expect(labels).toEqual(["This computer", "On junco"]);
    const options = [...target.querySelectorAll<HTMLOptionElement>("select option")].map(o => [o.value, o.textContent]);
    expect(options).toEqual([["best", "Best available"], ["slskd", "Soulseek"], ["youtube", "YouTube"], ["bandcamp", "Bandcamp"], ["soundcloud", "SoundCloud"], ["monochrome", "Monochrome"]]);
    unmount(component); target.remove();
  });

  it("remembers the source and falls back to best for anything unknown", () => {
    const values = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => values.get(k) ?? null, setItem: (k: string, v: string) => values.set(k, v) });
    expect(preferredSource()).toBe("best");
    rememberSource("youtube");
    expect(preferredSource()).toBe("youtube");
    values.set("burrata.linkedDownloadSource", "napster");
    expect(preferredSource()).toBe("best");
    vi.unstubAllGlobals();
  });

  it("shows the four steps of a server download in order", () => {
    const states = (phase: Parameters<typeof linkedSteps>[0]) => linkedSteps(phase).map(s => s.state);
    expect(linkedSteps("matching").map(s => s.label)).toEqual(["Searching", "Downloading", "Importing to Lidarr", "In Jellyfin"]);
    expect(states("matching")).toEqual(["current", "todo", "todo", "todo"]);
    expect(states("downloading")).toEqual(["done", "current", "todo", "todo"]);
    expect(states("importing")).toEqual(["done", "done", "current", "todo"]);
    expect(states("available")).toEqual(["done", "done", "done", "done"]);
    expect(states("failed")[0]).toBe("failed");
  });
});
