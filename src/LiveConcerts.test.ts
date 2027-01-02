// @vitest-environment jsdom
// @ts-expect-error Use the browser runtime to mount the Svelte view in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the component imports.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import LiveConcerts from "./LiveConcerts.svelte";
import type { ConcertYoutubeRead } from "./lib/concert-youtube";
import { concertDate, type LiveConcertCall, type LiveConcertsEntry, shortConcertDate } from "./lib/live-concerts";

const artist = { id: "a", name: "Example Artist", slug: "example-artist", musicbrainzId: null, url: "https://relisten.net/example-artist" };
const venue = { id: "v", name: "Example Hall", location: "Example City", showCount: 1 };
const show = { id: "s", date: "1977-05-08", venue, sourceCount: 2, url: `${artist.url}/1977/05/08` };
const sparseShow = { id: "t", date: "2017-05-27", venue: null, sourceCount: null, url: `${artist.url}/2017/05/27` };
const payload = (data: object) => ({ provider: "relisten", truncated: false, ...data });
const tapeId = "a".repeat(26);
const song = (id: string, title: string) => ({ id, title, artist: artist.name, album: "1977-05-08 Example Hall", durationSeconds: 131 });
let cleanup: (() => void) | undefined;

afterEach(() => {
  cleanup?.();
  cleanup = undefined;
  document.body.replaceChildren();
});

async function view(request: unknown, entry: LiveConcertsEntry = {}, allowed = true) {
  const main = document.createElement("main");
  document.body.append(main);
  const instance = mount(LiveConcerts, { target: main, props: { allowed, entry, request: request as LiveConcertCall } });
  cleanup = () => { void unmount(instance); };
  await tick();
  return instance;
}

async function settle() { await tick(); await Promise.resolve(); await tick(); }

async function press(label: string) {
  const button = [...document.querySelectorAll("button")].find(element => element.textContent?.trim() === label);
  expect(button, label).toBeDefined();
  button!.click();
  await settle();
}

/** Opens the filter window, if it is closed, and returns one of its fields. */
async function field<T extends Element = HTMLSelectElement>(label: string) {
  const opener = document.querySelector<HTMLButtonElement>('button.list-header-options')!;
  if (opener.getAttribute("aria-expanded") === "false") {
    opener.click();
    await settle();
  }
  return document.querySelector<T>(`[data-testid="filter-panel"] [aria-label="${label}"] select, select[aria-label="${label}"], [data-testid="filter-panel"] input[aria-label="${label}"]`)!;
}
async function choose(label: string, value: string) {
  const select = await field(label);
  select.value = value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}

async function type(query: string) {
  const input = document.querySelector<HTMLInputElement>("input[type=search]")!;
  input.value = query;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await tick();
}

async function chooseArtist() {
  const row = [...document.querySelectorAll<HTMLButtonElement>(".concert-artists button.phone-row-main")].find(button => button.textContent?.includes(artist.name));
  expect(row).toBeDefined();
  row!.click();
  await settle();
}

it("browses a selected artist by year, keeps tapes separate and restores the original list on Back", async () => {
  const namesake = { ...artist, id: "namesake", slug: "another-artist", url: "https://relisten.net/another-artist?signature=hidden" };
  const request = vi.fn(async (tool: string, args: Record<string, unknown>) => {
    switch (tool) {
      case "search_live_artists": return payload({ artists: [artist, namesake] });
      case "list_live_shows": return payload({ shows: args.year === 2017 ? [sparseShow] : [show], years: [
        { year: 2017, showCount: 1 }, { year: 1977, showCount: 1 },
      ], nextCursor: null, nextOffset: null });
      case "get_live_show": return payload({ show, sources: [
        { id: `source_${tapeId}`, name: "Mixing desk", url: `${show.url}?source=${tapeId}`, tracks: [
          { id: "song", title: "First Song", durationSeconds: 131, track: song("one", "First Song") }, { id: "lost", title: "Lost Song", durationSeconds: null },
        ] },
        { id: "different", name: "Audience recording", url: "https://example.invalid/recording", tracks: [] },
      ] });
      default: throw new Error(`Unexpected tool ${tool}`);
    }
  });
  const onPlay = vi.fn(), onDownloadAlbum = vi.fn();
  const open = vi.spyOn(window, "open").mockImplementation(() => null);
  const main = document.body.appendChild(document.createElement("main"));
  const instance = mount(LiveConcerts, { target: main, props: { allowed: true, entry: { artist: { name: artist.name } }, request: request as unknown as LiveConcertCall, tracks: { onPlay, onDownloadAlbum } } });
  cleanup = () => { void unmount(instance); };
  await settle();
  await settle();
  expect(request).toHaveBeenCalledTimes(1);
  expect(document.querySelectorAll(".concert-artists .phone-row-menu")).toHaveLength(1);
  await chooseArtist();

  await choose("Years from", "2017");
  await choose("Years to", "2017");
  expect(request).toHaveBeenLastCalledWith("list_live_shows", { artistId: "a", year: 2017, limit: 20 }, expect.any(AbortSignal));
  expect(document.body.textContent).toContain("Venue unknown");
  await choose("Years to", "1977");
  await choose("Years from", "1977");
  expect(request).toHaveBeenLastCalledWith("list_live_shows", { artistId: "a", year: 1977, limit: 20 }, expect.any(AbortSignal));
  document.querySelector<HTMLButtonElement>(".concert-row button.phone-row-main")!.click();
  await settle();
  expect(request).toHaveBeenLastCalledWith("get_live_show", { artistId: "a", date: "1977-05-08", showId: "s" }, expect.any(AbortSignal));
  // One concert is drawn like an album: its header, the shared song list, and no tabs or headings.
  expect(document.querySelector(".album-hero h1")?.textContent).toContain(venue.name);
  expect(document.body.textContent).toContain(concertDate("1977-05-08"));
  expect(document.querySelector(".album-hero")?.textContent).not.toContain("1977-05-08");
  expect(document.querySelector('[role="tablist"]')).toBeNull();
  expect(document.body.textContent).toContain("First Song");
  expect(document.body.textContent).toContain("2:11");
  expect(document.body.textContent).toContain("Lost Song");
  expect(document.body.textContent).not.toContain("★");
  const playButton = document.querySelector<HTMLButtonElement>(".album-header-actions button")!;
  playButton.click();
  await settle();
  expect(onPlay).toHaveBeenCalledWith(expect.objectContaining({ id: "one" }), [expect.objectContaining({ id: "one" })], 0);
  const menu = async (label: string) => {
    document.querySelector<HTMLButtonElement>('[aria-label="More concert actions"]')!.click();
    await settle();
    const item = [...document.querySelectorAll("button")].find(button => button.textContent?.trim() === label);
    expect(item, label).toBeDefined();
    item!.click();
    await settle();
  };
  await menu("Show on Relisten");
  expect(open).toHaveBeenCalledWith(`${show.url}?source=${tapeId}`, "_blank", "noopener,noreferrer");
  await menu("Download concert");
  expect(onDownloadAlbum).toHaveBeenCalledWith([expect.objectContaining({ id: "one" })]);

  const source = document.querySelector<HTMLSelectElement>("select.tape-choice")!;
  source.value = "different";
  source.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(document.body.textContent).toContain("no published tracklist");
  await menu("Show on Relisten");
  expect(open).toHaveBeenLastCalledWith(show.url, "_blank", "noopener,noreferrer");
  open.mockRestore();
  // The filter window reads the venues each time it opens without them; concerts and recordings are not read again.
  const reads = () => request.mock.calls.filter(call => call[0] !== "list_live_venues").length;
  const beforeBack = reads();
  expect(instance.back()).toBe(true);
  await settle();
  expect((await field("Years from"))?.value).toBe("1977");
  expect(document.body.textContent).toContain(venue.name);
  expect(instance.forward()).toBe(true);
  await settle();
  expect(document.querySelector<HTMLSelectElement>("select.tape-choice")?.value).toBe("different");
  expect(reads()).toBe(beforeBack);
});

it("uses artist-scoped venues and sends only opened show references with song lookup", async () => {
  const request = vi.fn(async (tool: string) => {
    switch (tool) {
      case "search_live_artists": return payload({ artists: [artist] });
      case "list_live_venues": return payload({ venues: [venue], nextOffset: null });
      case "list_live_shows": return payload({ shows: [show], years: [], nextCursor: null, nextOffset: null });
      case "get_live_show": return payload({ show, sources: [] });
      case "search_live_songs": return payload({ coverage: "viewedShows", songs: [{ id: "song", title: "Song Title", performanceCount: null, shows: [show] }] });
      default: throw new Error(`Unexpected tool ${tool}`);
    }
  });
  const page = await view(request, { mode: "venues", query: artist.name });
  await press("Search");
  await chooseArtist();
  await type("Example City");
  await press("Search");
  expect(request).toHaveBeenLastCalledWith("list_live_venues", { artistId: "a", query: "Example City", limit: 20 }, expect.any(AbortSignal));
  document.querySelector<HTMLButtonElement>("button.result")!.click();
  await settle();
  expect(request).toHaveBeenLastCalledWith("list_live_shows", { artistId: "a", venueId: "v", limit: 20 }, expect.any(AbortSignal));
  document.querySelector<HTMLButtonElement>(".concert-row button.phone-row-main")!.click();
  await settle();
  // One concert has no tabs of its own: they are on the lists behind it.
  page.back();
  await settle();
  await press("Live songs");
  await type("Song Title");
  await press("Search");
  expect(request).toHaveBeenLastCalledWith("search_live_songs", {
    artistId: "a", query: "Song Title", viewedShows: [{ id: "s", date: "1977-05-08" }],
  }, expect.any(AbortSignal));
  expect(document.body.textContent).toContain("Partial results from the shows");
});

it("adds a Back step for opened pages only, not for tabs or filters, and leaves Back to the app", async () => {
  const request = vi.fn(async (tool: string) => {
    switch (tool) {
      case "search_live_artists": return payload({ artists: [artist] });
      case "list_live_venues": return payload({ venues: [venue], nextOffset: null });
      case "list_live_shows": return payload({ shows: [show], years: [{ year: 1977, showCount: 1 }], nextCursor: null, nextOffset: null });
      case "get_live_show": return payload({ show, sources: [] });
      default: throw new Error(`Unexpected tool ${tool}`);
    }
  });
  const onNavigate = vi.fn();
  const main = document.createElement("main");
  document.body.append(main);
  const instance = mount(LiveConcerts, { target: main, props: { allowed: true, entry: { query: artist.name }, request: request as unknown as LiveConcertCall, onNavigate, onBack: vi.fn() } as never });
  cleanup = () => { void unmount(instance); };
  await tick();
  expect([...main.querySelectorAll("button")].map(button => button.textContent?.trim())).not.toContain("Back");
  await press("Search");
  expect(main.querySelector(".concert-artists .phone-row-title")?.textContent).toBe(artist.name);
  await chooseArtist();
  expect(onNavigate).toHaveBeenCalledTimes(1);
  await press("Venues");
  await press("Live songs");
  await press("Shows");
  await choose("Years from", "1977");
  expect(onNavigate).toHaveBeenCalledTimes(1);
  main.querySelector<HTMLButtonElement>(".concert-row button.phone-row-main")!.click();
  await settle();
  expect(onNavigate).toHaveBeenCalledTimes(2);
});

it("asks Relisten for each chosen venue and year, and for a typed song", async () => {
  const other = { ...venue, id: "w", name: "Other Room", showCount: 3 };
  const later = { ...show, id: "u", date: "1980-02-01", venue: other };
  const request = vi.fn(async (tool: string, args: Record<string, unknown>) => {
    switch (tool) {
      case "search_live_artists": return payload({ artists: [artist] });
      case "list_live_venues": return payload({ venues: [venue, other], nextOffset: null });
      case "list_live_shows": return payload({ shows: args.venueId === "w" ? [later] : [show], years: [{ year: 1980, showCount: 1 }, { year: 1977, showCount: 1 }], nextCursor: null, nextOffset: null });
      case "search_live_songs": return payload({ coverage: "catalog", songs: [{ id: "x", title: "Song Title", performanceCount: 2, shows: [show, later] }] });
      default: throw new Error(`Unexpected tool ${tool}`);
    }
  });
  await view(request, { artist: { name: artist.name } });
  await settle();
  await chooseArtist();
  await field("Venue");
  await settle();
  const add = async (label: string) => {
    // The shared several-choices field: each choice adds one.
    const chip = [...document.querySelectorAll<HTMLButtonElement>('[data-testid="filter-panel"] [aria-label="Venue"] button.fp-chip')].find(button => button.textContent === label);
    expect(chip, label).toBeDefined();
    chip!.click();
    await settle();
    await settle();
  };
  await add("Example Hall (1)");
  await add("Other Room (3)");
  // Several halls are "either": each is asked for, and the concerts of both are listed.
  expect(request).toHaveBeenCalledWith("list_live_shows", { artistId: "a", venueId: "v", limit: 20 }, expect.any(AbortSignal));
  expect(request).toHaveBeenLastCalledWith("list_live_shows", { artistId: "a", venueId: "w", limit: 20 }, expect.any(AbortSignal));
  const rows = () => [...document.querySelectorAll(".concert-row .phone-row-title")].map(item => item.textContent);
  expect(rows()).toEqual(["Other Room", "Example Hall"]);
  // A year narrows what the venues answered.
  await choose("Years from", "1980");
  expect(rows()).toEqual(["Other Room"]);

  vi.useFakeTimers();
  const song = await field<HTMLInputElement>("Song");
  song.value = "Song Title";
  song.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(600);
  vi.useRealTimers();
  await settle();
  expect(request).toHaveBeenLastCalledWith("search_live_songs", { artistId: "a", query: "Song Title" }, expect.any(AbortSignal));
  expect(rows()).toEqual(["Other Room"]);
});

it("opens a collection from the filter window, narrows it there and opens one of its recordings", async () => {
  const crew = { ...artist, id: "c", name: "North Crew", slug: "north-crew", recordings: 2 };
  const request = vi.fn(async (tool: string) => {
    switch (tool) {
      case "list_live_collections": return payload({ collections: [{ id: "collection_x", name: "Scene Tapes", showCount: 2, artistCount: 1 }] });
      case "list_live_collection_shows": return payload({ shows: [{ ...show, artist: crew }], total: 1, years: [{ year: 1977, showCount: 1 }], venues: [{ id: null, name: "Example Hall", location: null, showCount: 1 }], nextOffset: null });
      case "get_live_show": return payload({ show, sources: [] });
      default: throw new Error(`Unexpected tool ${tool}`);
    }
  });
  await view(request);
  await field("Collection");
  await settle();
  await choose("Collection", "collection_x");
  expect(request).toHaveBeenLastCalledWith("list_live_collection_shows", { collectionId: "collection_x", limit: 20 }, expect.any(AbortSignal));
  expect(document.querySelector("h1")?.textContent?.trim()).toBe("Scene Tapes");
  expect(document.querySelector(".concert-row .phone-row-title")?.textContent).toBe("North Crew");
  await choose("Years from", "1977");
  expect(request).toHaveBeenLastCalledWith("list_live_collection_shows", { collectionId: "collection_x", limit: 20, yearFrom: 1977 }, expect.any(AbortSignal));
  document.querySelector<HTMLButtonElement>(".concert-row button.phone-row-main")!.click();
  await settle();
  expect(request).toHaveBeenLastCalledWith("get_live_show", { artistId: "c", date: "1977-05-08", showId: "s" }, expect.any(AbortSignal));
});

it("cancels a pending search, ignores a late answer and retries the current query", async () => {
  let finish: ((result: unknown) => void) | undefined;
  const request = vi.fn()
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockRejectedValueOnce(new Error("private provider details"))
    .mockResolvedValueOnce(payload({ artists: [artist] }));
  await view(request, { query: "Old artist" });
  await press("Search");
  await press("Cancel");
  expect(request.mock.calls[0]![2].aborted).toBe(true);
  finish?.(payload({ artists: [{ ...artist, name: "Late artist" }] }));
  await settle();
  expect(document.body.textContent).not.toContain("Late artist");
  await type(artist.name);
  await press("Search");
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Could not load artists.");
  expect(document.body.textContent).not.toContain("private provider details");
  await press("Retry");
  expect(request).toHaveBeenLastCalledWith("search_live_artists", { query: artist.name, limit: 20 }, expect.any(AbortSignal));
  expect(document.querySelector(".concert-artists button.phone-row-main")?.textContent).toContain(artist.name);
});

it("omits search and makes no request when the grant is unavailable", async () => {
  const request = vi.fn();
  await view(request, { query: artist.name }, false);
  expect(document.querySelector("input")).toBeNull();
  expect(document.body.textContent).toContain("unavailable for this session");
  expect(request).not.toHaveBeenCalled();
});

it("offers YouTube only on a granted show and requests video metadata after explicit actions", async () => {
  const id = "fixture1234";
  const url = `https://www.youtube.com/watch?v=${id}`;
  const candidate = {
    id: `youtube:${id}`, url, provider: "youtube", title: "Example Artist May 8, 1977 Example Hall Full Concert",
    durationSeconds: 4200,
  };
  const youtubeRequest = vi.fn<ConcertYoutubeRead>(async (args) => ({
    sourceId: "youtube", results: [{
      id: candidate.id, url, sourceId: "youtube", kind: "video",
      data: { providerId: id, provenance: {
        audioCandidate: candidate,
        ...(args.exactVideoUrl ? { youtubeDescription: "0:00 Intro\n5:11 First Song\n8:10 Second Song" } : {}),
      } },
    }],
  }));
  const showState = {
    current: { page: { kind: "show" as const, artist, show, song: "First Song", sourceId: "tape", details: { show, truncated: false, sources: [{ id: "tape", name: "Recording", url: show.url,
      tracks: ["Intro", "First Song", "Second Song"].map(title => ({ id: title, title, durationSeconds: null })) }] } }, scroll: 0 },
    history: [{ page: { kind: "artists" as const, query: "", results: null }, scroll: 0 }], future: [], viewed: [],
  };
  const target = document.createElement("main");
  document.body.append(target);
  const denied = mount(LiveConcerts, { target, props: { allowed: true, initialState: showState, youtubeRequest } });
  await settle();
  expect(target.textContent).not.toContain("Find on YouTube");
  await unmount(denied);

  // 8 May could be read as 5 August: whether the artist played then is asked only when a song is looked up.
  const otherDate = vi.fn(async () => payload({ shows: [], years: [], nextCursor: null, nextOffset: null }));
  const granted = mount(LiveConcerts, { target, props: { allowed: true, initialState: showState, youtubeAllowed: true, youtubeRequest, request: otherDate as unknown as LiveConcertCall } });
  cleanup = () => { void unmount(granted); };
  await settle();
  expect(youtubeRequest).not.toHaveBeenCalled();
  expect(target.querySelector<HTMLInputElement>("input")?.value).toBe("First Song");

  target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(youtubeRequest).toHaveBeenCalled());
  await settle();
  expect(otherDate).toHaveBeenCalledExactlyOnceWith("list_live_shows", { artistId: "a", year: 1977, limit: 100 }, expect.any(AbortSignal));
  expect(youtubeRequest).toHaveBeenCalledExactlyOnceWith({
    query: "full concert Example Artist 1977-05-08 First Song", sourceIds: ["youtube"], kinds: ["video"], limit: 6,
  }, expect.any(AbortSignal));
  expect(target.querySelector(`a[href="${url}"]`)?.textContent).toContain("Concert video");
  expect(target.textContent).toContain("No verified timestamp");

  await press("Check for a timestamp");
  await vi.waitFor(() => expect(youtubeRequest).toHaveBeenCalledTimes(2));
  await settle();
  expect(youtubeRequest).toHaveBeenLastCalledWith({
    query: url, sourceIds: ["youtube"], kinds: ["video"], limit: 1, exactVideoUrl: true,
  }, expect.any(AbortSignal));
  expect(target.querySelector(`a[href="${url}&t=311s"]`)?.textContent).toContain("Published timestamp");

  expect(granted.back()).toBe(true);
  await settle();
  expect(target.querySelector(`a[href="${url}&t=311s"]`)).toBeNull();
  expect(granted.forward()).toBe(true);
  await settle();
  expect(target.querySelector(`a[href="${url}&t=311s"]`)?.textContent).toContain("Published timestamp");
  expect(youtubeRequest).toHaveBeenCalledTimes(2);

  let finish: (response: unknown) => void = () => {};
  youtubeRequest.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(youtubeRequest).toHaveBeenCalledTimes(3));
  const pendingSignal = youtubeRequest.mock.lastCall![1];
  await unmount(granted);
  cleanup = undefined;
  expect(pendingSignal.aborted).toBe(true);
  finish({ sourceId: "youtube", results: [] });
  await settle();
  expect(target.querySelector(`a[href="${url}"]`)).toBeNull();
});

it("searches a named artist at once, and not again when the page is returned to", async () => {
  const request = vi.fn(async () => payload({ artists: [artist] }));
  const states: unknown[] = [];
  const main = document.body.appendChild(document.createElement("main"));
  const open = (initialState?: unknown) => mount(LiveConcerts, { target: main, props: { allowed: true, entry: { artist: { name: artist.name } }, request: request as never, initialState: initialState as never, onStateChange: (state: unknown) => states.push(state) } });
  let page = open();
  await settle();
  expect(request).toHaveBeenCalledTimes(1);
  expect(document.querySelector(".concert-artists button.phone-row-main")?.textContent).toContain(artist.name);
  await unmount(page);
  page = open(states[states.length - 1]);
  await settle();
  expect(request).toHaveBeenCalledTimes(1);
  expect(document.querySelector(".concert-artists button.phone-row-main")?.textContent).toContain(artist.name);
  await unmount(page);
});

it("narrows the loaded concert artists without asking again, and says when more exist", async () => {
  const other = { ...artist, id: "b", name: "Second Ensemble", slug: "second" };
  const request = vi.fn(async () => ({ ...payload({ artists: [artist, other] }), truncated: true }));
  await view(request);
  await type("Ex");
  await press("Search");
  const filter = document.querySelector<HTMLInputElement>('[aria-label="Filter loaded artists"]')!;
  filter.value = "Second";
  filter.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  expect([...document.querySelectorAll(".concert-artists .phone-row-title")].map(item => item.textContent)).toEqual(["Second Ensemble"]);
  expect(document.body.textContent).toContain("Covers only the 2 loaded; more exist.");
  expect(request).toHaveBeenCalledTimes(1);
});

it("shows one status line only while filtered, and Reset shows every artist again", async () => {
  const other = { ...artist, id: "b", name: "Second Ensemble", slug: "second" };
  await view(vi.fn(async () => payload({ artists: [artist, other] })));
  await type("Ex");
  await press("Search");
  expect(document.querySelector(".list-status-line")).toBeNull();
  const filter = document.querySelector<HTMLInputElement>('[aria-label="Filter loaded artists"]')!;
  filter.value = "Second";
  filter.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  expect(document.querySelector(".list-status-line")?.textContent).toContain("1 of 2 artists · 1 filter");
  await press("Reset");
  expect(document.querySelector(".list-status-line")).toBeNull();
  expect(document.querySelectorAll(".concert-artists button.phone-row-main")).toHaveLength(2);
});

it("puts the Relisten link of a phone row into that row's menu", async () => {
  const main = document.createElement("main");
  document.body.append(main);
  const page = mount(LiveConcerts, { target: main, props: { allowed: true, entry: { artist: { name: artist.name } },
    phoneNav: { types: [{ id: "concerts", label: "Concerts" }], type: "concerts", onType: () => undefined },
    request: (async () => payload({ artists: [artist] })) as unknown as LiveConcertCall } });
  cleanup = () => { void unmount(page); };
  await settle();
  await settle();
  expect(document.querySelector(".concert-artists a")).toBeNull();
  document.querySelector<HTMLButtonElement>(`[aria-label="More actions for ${artist.name}"]`)!.click();
  await settle();
  expect(document.querySelector<HTMLAnchorElement>("a.sheet-row")?.href).toBe(artist.url);
});

it("shows one artist's concerts inside another page, sorts them oldest first and hands a chosen one over", async () => {
  const request = vi.fn(async (_tool: string, args: { year?: number }) => ({
    provider: "relisten", truncated: false, nextCursor: null, nextOffset: null,
    years: [{ year: 2017, showCount: 1 }, { year: 1977, showCount: 1 }],
    shows: args.year === 1977 ? [{ ...show, id: "old", date: "1977-05-08" }] : args.year === 2017 ? [{ ...show, id: "new", date: "2017-01-02" }] : [{ ...show, id: "old", date: "1977-05-08" }, { ...show, id: "new", date: "2017-01-02" }],
  }));
  const opened = vi.fn();
  const main = document.createElement("main");
  document.body.append(main);
  const instance = mount(LiveConcerts, { target: main, props: { allowed: true, embedded: artist, onOpenShow: opened, request: request as unknown as LiveConcertCall } });
  cleanup = () => { void unmount(instance); };
  await settle(); await settle();
  expect(main.querySelector("h1")).toBeNull();
  const dates = () => [...main.querySelectorAll(".concert-row .phone-row-subtext")].map(item => item.textContent?.split(" · ")[0]);
  expect(dates()).toEqual([shortConcertDate("2017-01-02"), shortConcertDate("1977-05-08")]);
  main.querySelector<HTMLButtonElement>('[data-testid="list-header"] button[aria-haspopup]')!.click();
  await settle();
  const oldest = [...main.querySelectorAll<HTMLElement>('[role="menuitemradio"], [role="radio"], button')].find(item => /oldest/i.test(item.textContent ?? ""));
  expect(oldest, main.innerHTML).toBeDefined();
  oldest!.click();
  await settle(); await settle();
  expect(request).toHaveBeenCalledWith("list_live_shows", { artistId: "a", year: 1977, limit: 20 }, expect.any(AbortSignal));
  expect(dates()[0]).toBe(shortConcertDate("1977-05-08"));
  main.querySelector<HTMLButtonElement>(".concert-row button.phone-row-main")!.click();
  expect(opened).toHaveBeenCalledWith(artist, expect.objectContaining({ date: "1977-05-08" }));
});

it("keeps the pages of an artist's concerts in one drop-down on a phone, and in tabs on a computer", async () => {
  const phoneLayout = await import("./lib/phone.svelte");
  const request = vi.fn(async (tool: string) => tool === "list_live_venues" ? payload({ venues: [venue], nextOffset: null })
    : tool === "search_live_songs" ? payload({ coverage: "catalog", songs: [] })
    : payload({ shows: [show], years: [{ year: 1977, showCount: 1 }], nextCursor: null, nextOffset: null }));
  let saved: unknown;
  const open = async (phone: boolean, initialState?: unknown) => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
    cleanup?.();
    document.body.replaceChildren();
    const main = document.createElement("main");
    document.body.append(main);
    const instance = mount(LiveConcerts, { target: main, props: { allowed: true, embedded: artist, initialState: initialState as never,
      onStateChange: (state: unknown) => { saved = state; }, request: request as unknown as LiveConcertCall } });
    cleanup = () => { void unmount(instance); };
    await settle(); await settle();
    return main;
  };
  const button = () => document.querySelector<HTMLButtonElement>(".embedded-page");
  const choosePage = async (label: string) => {
    button()!.click();
    await settle();
    [...document.querySelectorAll<HTMLButtonElement>(".sheet-row")].find(row => row.textContent === label)!.click();
    await settle(); await settle();
  };
  try {
    let main = await open(true);
    // One row: the drop-down is inside the filter row, and there is no row of tabs.
    expect(main.querySelector('[role="tablist"]')).toBeNull();
    expect(main.querySelector('[data-testid="list-header"] .embedded-page')?.textContent).toContain("Shows");
    await choosePage("Venues");
    expect(request).toHaveBeenCalledWith("list_live_venues", expect.objectContaining({ artistId: "a" }), expect.any(AbortSignal));
    expect(button()?.textContent).toContain("Venues");
    await choosePage("Live songs");
    expect(button()?.textContent).toContain("Live songs");
    // Coming back from elsewhere keeps the page chosen.
    main = await open(true, saved);
    expect(button()?.textContent).toContain("Live songs");
    main = await open(false);
    expect(button()).toBeNull();
    expect([...main.querySelectorAll('[role="tab"]')].map(tab => tab.textContent?.trim())).toEqual(["Shows", "Venues", "Live songs"]);
  } finally { vi.restoreAllMocks(); }
});
