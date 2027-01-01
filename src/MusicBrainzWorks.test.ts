// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import MusicBrainzWorks from "./MusicBrainzWorks.svelte";
import { imslpSearchUrl } from "./lib/composed-works";

const artist = "24f1766e-9635-4d58-a4d4-9413f9f98a4c";
const work = "55b871c7-5174-422b-9987-01b96e292fbd";
const part = "b80b189d-f15e-39fe-b965-a9ba030383d0";
const recording = "6581d55b-4dd1-402b-9725-64df3b767b8e";
const composer = { mbid: artist, name: "J. S. Bach", joinPhrase: "" };
const summary = { mbid: work, title: "Cello Suite no. 1", composers: [composer], parents: [],
  hasParts: true, catalogueNumbers: [{ number: "BWV 1007" }], relationsTruncated: false };
const details = { ...summary, parts: [{ work: { mbid: part, title: "Prélude" }, order: 1 }] };

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (instance) await unmount(instance);
  instance = undefined;
  document.body.innerHTML = "";
  vi.unstubAllGlobals();
});

function setup(call: ReturnType<typeof vi.fn>, props = {}) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(MusicBrainzWorks, { target, props: { call, artistMbid: artist, composerName: "J. S. Bach", ...props } as never });
  const button = (label: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent?.trim() === label);
  return { target, button };
}

async function settle() {
  for (let i = 0; i < 5; i++) { await Promise.resolve(); await tick(); }
}

it("opens works only on activation, pages past a filtered page and navigates parts and credits on a phone", async () => {
  vi.stubGlobal("innerWidth", 360);
  const onOpenArtist = vi.fn();
  const call = vi.fn(async (name, args) => {
    if (name === "list_composer_works") return args.offset
      ? { items: [summary], hasMore: false, nextOffset: null }
      : { items: [], hasMore: true, nextOffset: 25 };
    if (name === "get_catalog_work") return { work: args.workMbid === work ? details : { ...summary, mbid: part, title: "Prélude", parts: [], parents: [{ work: summary }] } };
    if (name === "list_work_recordings") return { items: [{ mbid: recording, title: "Recorded Prélude", artists: [composer], performances: [{ attributes: ["live"] }] }], hasMore: false, nextOffset: null };
    return undefined;
  });
  const { target, button } = setup(call, { onOpenArtist });
  await settle();
  expect(call).not.toHaveBeenCalled();
  const open = button("Browse MusicBrainz works")!;
  expect(open.getAttribute("aria-expanded")).toBe("false");
  open.focus();
  expect(document.activeElement).toBe(open);
  open.click();
  await settle();
  expect(open.getAttribute("aria-expanded")).toBe("true");
  expect(target.textContent).toContain("No composer credits matched on this page");
  button("Load more works")!.click();
  await settle();
  expect(call).toHaveBeenCalledWith("list_composer_works", { artistMbid: artist, offset: 25, limit: 25 });
  button("Cello Suite no. 1")!.click();
  await settle();
  expect(document.activeElement?.textContent).toBe("Cello Suite no. 1");
  expect(target.textContent).toContain("Local availability has not been confirmed for this work");
  expect(call.mock.calls.some(([name]) => name === "list_work_recordings")).toBe(false);
  button("Prélude")!.click();
  await settle();
  expect(document.activeElement?.textContent).toBe("Prélude");
  button("Show linked recordings")!.click();
  await settle();
  expect(target.textContent).toContain("Recorded Prélude");
  expect(target.textContent).toContain("live");
  const credits = [...target.querySelectorAll<HTMLButtonElement>("button")].filter(node => node.textContent === composer.name);
  const credit = credits[credits.length - 1];
  credit?.click();
  expect(onOpenArtist).toHaveBeenCalledWith(composer);
  button("Back to previous work")!.click();
  await settle();
  expect(document.activeElement?.textContent).toBe("Cello Suite no. 1");
  button("Close MusicBrainz works")!.click();
  await settle();
  expect(document.activeElement).toBe(open);
});

it("retries catalog errors with the same exact ID and leaves IMSLP as an explicit action", async () => {
  const call = vi.fn().mockRejectedValueOnce(Error("private provider response"))
    .mockResolvedValueOnce({ items: [summary], hasMore: false, nextOffset: null });
  const { target, button } = setup(call);
  button("Browse MusicBrainz works")!.click();
  await settle();
  expect(target.textContent).toContain("Could not load MusicBrainz works");
  expect(target.textContent).not.toContain("private provider response");
  button("Retry works")!.click();
  await settle();
  expect(call.mock.calls[0]).toEqual(call.mock.calls[1]);
  expect(call.mock.calls.some(([name]) => name === "open_external_url")).toBe(false);
  button("Search IMSLP for this composer")!.click();
  expect(call).toHaveBeenLastCalledWith("open_external_url", { url: imslpSearchUrl("J. S. Bach") });
});

it("shows a locally available excerpt only for the same work and plays only its local tracks", async () => {
  const onPlayLocalRecording = vi.fn();
  const local = { id: "local:1", localAvailability: "available" };
  const remote = { id: "musicbrainz:2", localAvailability: "missing" };
  const call = vi.fn(async () => ({ work: details }));
  const { target, button } = setup(call, {
    initialWork: { mbid: work, title: summary.title },
    localWorks: [
      { musicbrainzId: part, recordings: [{ key: "other", performers: ["Other performer"], tracks: [local], complete: true }] },
      { musicbrainzId: work, recordings: [{ key: "exact", performers: ["Cellist"], tracks: [local, remote], complete: true }] },
    ],
    onPlayLocalRecording,
  });
  button("Explore on MusicBrainz")!.click();
  await settle();
  expect(target.textContent).toContain("Available locally");
  expect(target.textContent).toContain("Partial performance");
  expect(target.textContent).not.toContain("Other performer");
  button("Play Cellist")!.click();
  expect(onPlayLocalRecording).toHaveBeenCalledWith(expect.objectContaining({ tracks: [local], complete: false }));
});

it("encodes work and composer text without forwarding URLs or filesystem paths", () => {
  const search = new URL(imslpSearchUrl("Fauré", "Pelléas & Mélisande #4")!);
  expect(search.origin).toBe("https://imslp.org");
  expect(search.pathname).toBe("/index.php");
  expect(search.searchParams.get("title")).toBe("Special:Search");
  expect(search.searchParams.get("search")).toBe("Fauré Pelléas & Mélisande #4");
  expect(search.hash).toBe("");
  expect(imslpSearchUrl(null, "/home/owner/music/file.flac")).toBeNull();
  expect(imslpSearchUrl("https://private.example/artist")).toBeNull();
});

it("filters only loaded recordings by verified roles and keeps pagination explicit", async () => {
  const creditedOrchestra = { mbid: "087f4ee5-a070-4c99-86ba-7093199586e9", name: "Fixture Orchestra", joinPhrase: "" };
  const verifiedOrchestra = { ...creditedOrchestra, mbid: "450865b9-2501-4b24-be50-7386564d8f72" };
  const recordings = [
    { mbid: recording, title: "Verified ensemble recording", artists: [composer],
      performers: [{ artist: verifiedOrchestra, role: "ensemble", attributes: [] }], performances: [] },
    { mbid: "d5993c8f-337e-4ca1-a4ba-1d38eea021b7", title: "Role unknown recording", artists: [creditedOrchestra], performances: [] },
  ];
  const call = vi.fn(async (name, args) => {
    if (name === "get_catalog_work") return { work: details };
    if (name === "list_work_recordings") return args.offset
      ? { items: [], hasMore: false, nextOffset: null }
      : { items: recordings, hasMore: true, nextOffset: 2 };
    return undefined;
  });
  const { target, button } = setup(call, { initialWork: { mbid: work, title: summary.title } });
  button("Explore on MusicBrainz")!.click();
  await settle();
  button("Show linked recordings")!.click();
  await settle();
  expect(target.textContent).toContain("Showing 2 of 2 loaded recordings. More pages are available.");
  const role = target.querySelector<HTMLSelectElement>(".performer-filters select")!;
  role.value = "ensemble";
  role.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(button("Verified ensemble recording")).toBeDefined();
  expect(button("Role unknown recording")).toBeUndefined();
  expect(target.textContent).toContain("Showing 1 of 2 loaded recordings. More pages are available.");
  const field = target.querySelector<HTMLInputElement>(".performer-filters input")!;
  field.value = "Unmatched";
  field.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  expect(target.textContent).toContain("Showing 0 of 2 loaded recordings. More pages are available.");
  expect(call.mock.calls.filter(([name]) => name === "list_work_recordings")).toHaveLength(1);
  button("Load more recordings")!.click();
  await settle();
  expect(call).toHaveBeenCalledWith("list_work_recordings", { workMbid: work, offset: 2, limit: 25 });
});
