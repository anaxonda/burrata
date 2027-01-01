// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import WorksDiscovery from "./WorksDiscovery.svelte";
import { invalidateClassicalLibrary } from "./lib/classical-library";
import { initialWorksDiscovery } from "./lib/works-discovery";
import type { Track } from "./lib/types";

const artist = "11111111-1111-4111-8111-111111111111";
const work = "22222222-2222-4222-8222-222222222222";
let instance: ReturnType<typeof mount> | undefined;

afterEach(async () => {
  if (instance) await unmount(instance);
  instance = undefined;
  document.body.innerHTML = "";
  invalidateClassicalLibrary();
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

it("reuses saved movement, catalogue and work identities and opens the existing library target", async () => {
  const track: Track = {
    id: "local:fixture", provider: "local", providerId: "/music/example.flac", sourceUrl: "",
    localPath: "/music/example.flac", title: "Prélude", artist: "Fixture Cellist", favorite: false,
    provenance: { source: "local file tags", embeddedClassical: { version: 1, work: "Cello Suite No. 1, BWV 1007", movement: "Prélude",
      movementNumber: 1, movementTotal: 1, composers: ["J. S. Bach"] } },
  };
  const call = vi.fn().mockResolvedValue({ total: 1, tracks: [track] });
  const searchComposers = vi.fn();
  const onOpenSaved = vi.fn();
  const view = setup({ call, allowLibrary: true, allowPublic: true, initialDraft: "Bach BWV 1007 Prelude", searchComposers, onOpenSaved });
  await settle();
  expect(call).not.toHaveBeenCalled();
  view.submit();
  await settle();
  expect(call).toHaveBeenCalledExactlyOnceWith("list_tracks_page", { view: "works", limit: 500, offset: 0 });
  expect(searchComposers).not.toHaveBeenCalled();
  const result = view.target.querySelector<HTMLButtonElement>(".result")!;
  expect(result.textContent).toContain("Cello Suite No. 1");
  result.click();
  expect(onOpenSaved).toHaveBeenCalledExactlyOnceWith("bach", "bach|c:bwv 1007");
  const query = view.target.querySelector<HTMLInputElement>("input")!;
  query.value = "Bach BWV 10070 Prelude";
  query.dispatchEvent(new Event("input", { bubbles: true }));
  view.submit();
  await settle();
  expect(view.target.querySelector(".result")).toBeNull();
  expect(view.target.textContent).toContain("No saved works matched");
  expect(call).toHaveBeenCalledTimes(1);
});

it("keeps the guest search public, retries safely and restores the chosen work without refetching", async () => {
  vi.stubGlobal("innerWidth", 360);
  const selection = { artist: { provider: "musicbrainz", id: artist }, name: "Composer Fixture", disambiguation: "Cellist" };
  const summary = { mbid: work, title: "Work Fixture", composers: [], parents: [], catalogueNumbers: [], parts: [] };
  const call = vi.fn(async (command: string) => command === "list_composer_works"
    ? { items: [summary], hasMore: false } : { work: summary });
  const searchComposers = vi.fn().mockRejectedValueOnce(new Error("upstream details")).mockResolvedValue([selection]);
  const props = { call, allowLibrary: false, allowPublic: true, initialDraft: selection.name, searchComposers };
  const view = setup({ ...props, initialState: initialWorksDiscovery("Unshared owner draft", true) });
  await settle();
  expect(view.target.querySelector("select")).toBeNull();
  expect(view.target.textContent).not.toContain("Unshared owner draft");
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
