// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const library = vi.hoisted(() => ({ snapshot: null as unknown }));
vi.mock("./lib/classical-library", async original => ({ ...await original<typeof import("./lib/classical-library")>(),
  loadClassicalLibrary: async () => library.snapshot, cachedClassicalLibrary: () => null }));
import WorksDiscovery from "./WorksDiscovery.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import { initialWorksDiscovery } from "./lib/works-discovery";
import type { Track } from "./lib/types";

const artist = "11111111-1111-4111-8111-111111111111";
const work = "22222222-2222-4222-8222-222222222222";
let instance: ReturnType<typeof mount> | undefined;

afterEach(async () => {
  vi.restoreAllMocks();
  if (instance) await unmount(instance);
  instance = undefined;
  document.body.innerHTML = "";
  vi.unstubAllGlobals();
});

async function settle() {
  for (let cycle = 0; cycle < 6; cycle++) { await Promise.resolve(); await tick(); }
}

function setup(props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(WorksDiscovery, { target, props: props as never });
  const button = (label: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent?.trim() === label);
  return {
    target, button, api: instance as unknown as ReturnType<typeof WorksDiscovery>,
    submit: () => target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })),
  };
}

it("searches composers only, points to Library Works, and plays own recordings", async () => {
  const track: Track = {
    id: "local:fixture", provider: "local", providerId: "/music/example.flac", sourceUrl: "",
    localPath: "/music/example.flac", title: "Prélude", artist: "Fixture Cellist", favorite: false, provenance: {},
  };
  library.snapshot = { truncated: false, index: { composers: [{ musicbrainzId: artist, works: [{
    musicbrainzId: work, key: "suite", composerKey: "bach", title: "Cello Suite No. 1",
    recordings: [{ key: "one", performers: ["Fixture Cellist"], album: "", tracks: [track], complete: true }] }] }] } };
  const summary = { mbid: work, title: "Cello Suite No. 1", composers: [{ mbid: artist, name: "J. S. Bach", joinPhrase: "" }], parents: [], catalogueNumbers: [], parts: [] };
  const call = vi.fn(async (command: string) => command === "list_composer_works" ? { items: [summary], hasMore: false } : { work: summary });
  const searchComposers = vi.fn().mockResolvedValue([{ artist: { provider: "musicbrainz", id: artist }, name: "J. S. Bach" }]);
  const onOpenLibrary = vi.fn(), onPlayTrack = vi.fn(), onOpenArtist = vi.fn();
  const view = setup({ call, allowLibrary: true, allowPublic: true, initialDraft: "Bach", searchComposers, onOpenLibrary, onPlayTrack, onOpenArtist });
  await settle();
  expect(view.target.querySelector("select")).toBeNull();
  expect(view.target.textContent).not.toContain("Saved works");
  expect(view.button("Back")).toBeUndefined();
  view.button("Library works")!.click();
  expect(onOpenLibrary).toHaveBeenCalledExactlyOnceWith();
  view.submit();
  await settle();
  view.target.querySelector<HTMLButtonElement>(".result")!.click();
  await settle();
  view.button(summary.title)!.click();
  await settle();
  view.button("J. S. Bach")!.click();
  expect(onOpenArtist).toHaveBeenCalledExactlyOnceWith({ provider: "musicbrainz", id: artist }, "J. S. Bach");
  const play = [...view.target.querySelectorAll("button")].find(button => button.textContent?.trim().startsWith("Play "));
  expect(play).toBeDefined();
  play!.click();
  await settle();
  expect(onPlayTrack).toHaveBeenCalledTimes(1);
  expect(onPlayTrack.mock.calls[0]![0].id).toBe(track.id);
});

it("on a phone keeps the field alone in its row and offers Library works only while there are no results", async () => {
  vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
  const searchComposers = vi.fn().mockResolvedValue([{ artist: { provider: "musicbrainz", id: artist }, name: "J. S. Bach" }]);
  const view = setup({ call: vi.fn(), allowLibrary: true, allowPublic: true, initialDraft: "Bach", searchComposers, onOpenLibrary: vi.fn() });
  await settle();
  expect(view.target.querySelector("form")!.textContent).not.toContain("Library works");
  expect(view.target.querySelector('form button[type="submit"]')?.classList.contains("sr-only")).toBe(true);
  expect(view.button("Library works")).toBeDefined();
  view.submit();
  await settle();
  expect(view.button("Library works")).toBeUndefined();
});

it("keeps the guest search public, retries safely and restores the chosen work without refetching", async () => {
  vi.stubGlobal("innerWidth", 360);
  const selection = { artist: { provider: "musicbrainz", id: artist }, name: "Composer Fixture", disambiguation: "Cellist" };
  const summary = { mbid: work, title: "Work Fixture", composers: [], parents: [], catalogueNumbers: [], parts: [] };
  const call = vi.fn(async (command: string) => command === "list_composer_works"
    ? { items: [summary], hasMore: false } : { work: summary });
  const searchComposers = vi.fn().mockRejectedValueOnce(new Error("upstream details")).mockResolvedValue([selection]);
  const props = { call, allowLibrary: false, allowPublic: true, initialDraft: selection.name, searchComposers };
  const view = setup({ ...props, initialState: initialWorksDiscovery(selection.name) });
  await settle();
  expect(view.button("Library works")).toBeUndefined();
  expect(searchComposers).not.toHaveBeenCalled();
  expect(call).not.toHaveBeenCalled();
  view.submit();
  await settle();
  expect(view.target.textContent).toContain("Could not search MusicBrainz composers");
  expect(view.target.textContent).not.toContain("upstream details");
  view.button("Retry")!.click();
  await settle();
  const choice = view.target.querySelector<HTMLButtonElement>(".result")!;
  choice.focus();
  expect(document.activeElement).toBe(choice);
  expect(call).not.toHaveBeenCalled();
  choice.click();
  await settle();
  expect(call).toHaveBeenCalledExactlyOnceWith("list_composer_works", { artistMbid: artist, offset: 0, limit: 25 });
  view.button(summary.title)!.click();
  await settle();
  expect(call).toHaveBeenLastCalledWith("get_catalog_work", { workMbid: work });
  view.target.querySelector<HTMLElement>(".works-discovery")!.scrollTop = 143;
  const snapshot = view.api.captureNavigation();
  expect(snapshot.browser?.openedWork?.mbid).toBe(work);
  await unmount(instance!);
  instance = undefined;
  const reopened = setup({ ...props, initialState: snapshot });
  await settle();
  expect(reopened.target.querySelector("h2")?.textContent).toBe(summary.title);
  expect(reopened.target.querySelector(".works-discovery")?.scrollTop).toBe(143);
  expect(call).toHaveBeenCalledTimes(2);
  expect(searchComposers).toHaveBeenCalledTimes(2);
});
