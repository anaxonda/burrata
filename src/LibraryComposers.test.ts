// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Use the same client signals as the compiled component.
import { get, set, state as signal } from "svelte/internal/client";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import LibraryComposers from "./LibraryComposers.svelte";
import { invalidateClassicalLibrary } from "./lib/classical-library";
import { initialLibraryBrowserState, type LibraryBrowserState } from "./lib/library";
import type { Track } from "./lib/types";

const mbid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
const tagged: Track[] = [1, 2].map(part => ({
  id: `local:${part}`, provider: "local", providerId: String(part), sourceUrl: `local:${part}`, artist: "Pianist",
  title: `Movement ${part}`, album: "Piano sonatas", localPath: `/music/sonatas/${part}.flac`, trackNumber: part, favorite: false,
  provenance: {
    source: "local file tags",
    embeddedClassical: { version: 1, work: "Sonata, Op. 2", movement: `Movement ${part}`, movementNumber: part, movementTotal: 2, composers: ["Beethoven"] },
  },
}));
const titled: Track[] = [
  ["Cello Suite No. 1 in G Major, BWV 1007: II. Allemande", "Johann Sebastian Bach, Yo-Yo Ma", "Suites", 2],
  ["Cello Suite No. 1 in G Major, BWV 1007: I. Prélude", "Johann Sebastian Bach, Yo-Yo Ma", "Suites", 1],
  ["Bach: Cello Suite No. 1 in G Major, BWV 1007: I. Prelude", "Mischa Maisky", "Maisky plays Bach", 1],
  ["Cello Suite No. 2 in D Minor, BWV 1008: I. Prélude", "Johann Sebastian Bach, Yo-Yo Ma", "Suites", 7],
  ["Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro", "Wiener Philarmoniker - Leonard Bernstein", "Mozart 3D", 8],
].map(([title, artist, album, trackNumber]) => ({
  id: `subsonic:${title}`, provider: "subsonic", providerId: String(title), sourceUrl: "", title: String(title), artist: String(artist),
  album: String(album), trackNumber: Number(trackNumber), favorite: false, provenance: {},
}));
// The same composer under a sort-name spelling and a MusicBrainz composer ID.
const sortName: Track = {
  id: "local:partita", provider: "local", providerId: "partita", sourceUrl: "", localPath: "/music/partita.flac", artist: "Hilary Hahn",
  title: "Partita No. 2 in D Minor, BWV 1004: V. Ciaccona", album: "Bach: Partitas", favorite: false,
  provenance: { composers: ["Bach, Johann Sebastian"], catalog: { artists: [{ provider: "musicbrainz", id: mbid(9), name: "Johann Sebastian Bach" }] } },
};

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (instance) await unmount(instance);
  instance = undefined;
  extra = {};
  document.body.innerHTML = "";
  invalidateClassicalLibrary();
});
const settle = async () => { for (let i = 0; i < 6; i++) { await new Promise(resolve => setTimeout(resolve, 0)); await tick(); } };

type ComposerCall = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

let extra: { trackActions?: Record<string, unknown>; props?: Record<string, unknown> } = {};
async function render(patch: Partial<LibraryBrowserState> = {}, rows: Track[] = [...titled, ...tagged, sortName], call = vi.fn<ComposerCall>(async (_command, args) => {
  const offset = Number(args?.offset ?? 0), limit = Number(args?.limit ?? 0);
  return { tracks: [...rows].reverse().slice(offset, offset + limit), total: rows.length };
}), showCatalogProviderFilter = false) {
  const onNavigate = vi.fn(), onStateChange = vi.fn(), onPlay = vi.fn(), onOpenComposerArtist = vi.fn();
  const target = document.createElement("div"); document.body.append(target);
  const browserState = { ...initialLibraryBrowserState(), tab: "works" as const, artistLayout: "list" as const, ...patch };
  const state = signal(browserState);
  instance = mount(LibraryComposers, { target, props: { call,
    get browserState() { return get(state); }, showCatalogProviderFilter, onNavigate, onStateChange, onOpenComposerArtist, trackActions: { onPlay, ...extra.trackActions }, ...extra.props } as never });
  await settle();
  const setSource = (entitySource: string) => set(state, { ...browserState, entitySource });
  return { target, call, onNavigate, onStateChange, onPlay, onOpenComposerArtist, setSource };
}
const cardNames = (target: HTMLElement) => [...target.querySelectorAll(".composer-card strong, .composer-card .phone-row-title")].map(node => node.textContent);

it("lists one row per composer, merging spellings, with works and recordings counts and the shared list controls", async () => {
  const { target, call, onStateChange, onNavigate } = await render();
  expect(call).toHaveBeenCalledWith("list_tracks_page", { view: "works", limit: 500, offset: 0 });
  expect(cardNames(target)).toEqual(["Johann Sebastian Bach", "Ludwig van Beethoven", "Wolfgang Amadeus Mozart"]);
  const bach = target.querySelector(".composer-card")!;
  expect(bach.textContent).toContain("3 works · 4 recordings");
  // The composer chip row is gone; the controls match the Artists tab.
  expect(target.querySelector(".composer-chips")).toBeNull();
  for (const label of ["Filter composers", "Sort and filter", "Sort by", "Library sources"]) {
    expect(target.querySelector(`[aria-label="${label}"]`)).not.toBeNull();
  }
  const input = target.querySelector<HTMLInputElement>('[aria-label="Filter composers"]')!;
  input.value = "Sonata";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  expect(onStateChange).toHaveBeenCalledWith(expect.objectContaining({ query: "Sonata" }));
  bach.querySelector<HTMLButtonElement>(".ec-title, .phone-row-main")!.click();
  expect(onNavigate).toHaveBeenCalledWith(expect.objectContaining({ composerKey: "bach", workKey: null, query: "" }));
});

it("filters composers by work text, availability and source, and sorts by recordings", async () => {
  expect(cardNames((await render({ query: "Sonata" })).target)).toEqual(["Ludwig van Beethoven"]);
  await unmount(instance); instance = undefined; document.body.innerHTML = "";
  expect(cardNames((await render({ query: "551" })).target)).toEqual(["Wolfgang Amadeus Mozart"]);
  await unmount(instance); instance = undefined; document.body.innerHTML = "";
  const local = await render({ availability: "local" });
  expect(cardNames(local.target)).toEqual(["Johann Sebastian Bach", "Ludwig van Beethoven"]);
  expect(local.target.querySelector(".composer-card")!.textContent).toContain("1 work · 1 recording");
  await unmount(instance); instance = undefined; document.body.innerHTML = "";
  const source = await render({ entitySource: "subsonic", classicalSort: "recordings", entityDescending: true });
  expect(cardNames(source.target)).toEqual(["Johann Sebastian Bach", "Wolfgang Amadeus Mozart"]);
});

it.each([
  ["__saved__", ["Johann Sebastian Bach", "Ludwig van Beethoven"]],
  ["subsonic", ["Johann Sebastian Bach", "Wolfgang Amadeus Mozart"]],
  ["saved,subsonic", ["Johann Sebastian Bach", "Ludwig van Beethoven", "Wolfgang Amadeus Mozart"]],
  ["none", []],
] as const)("uses exact saved membership for the %s copy-location selection", async (entitySource, names) => {
  const rows = [titled[0], titled[4], tagged[0]];
  const call = vi.fn<ComposerCall>(async (command, args) => {
    if (command !== "list_tracks_page") return null;
    const tracks = args?.provider === "saved" ? [titled[0], tagged[0]] : rows;
    return { tracks, total: tracks.length };
  });
  const { target } = await render({ entitySource }, rows, call);
  expect(cardNames(target)).toEqual(names);
  const savedCalls = call.mock.calls.filter(([command, args]) => command === "list_tracks_page" && args?.provider === "saved");
  expect(savedCalls).toHaveLength(entitySource === "__saved__" ? 1 : 0);
});

it("abandons a pending Local scan on server-only selection and caches a later success", async () => {
  const rows = [titled[0], titled[4], tagged[0]];
  let failFirst!: (reason: Error) => void;
  let attempts = 0;
  const call = vi.fn<ComposerCall>(async (command, args) => {
    if (command !== "list_tracks_page") return null;
    if (args?.provider !== "saved") return { tracks: rows, total: rows.length };
    if (++attempts === 1) return new Promise((_resolve, reject) => { failFirst = reject; });
    return { tracks: [titled[0], tagged[0]], total: 2 };
  });
  const { target, setSource } = await render({}, rows, call);
  expect(attempts).toBe(0);
  expect(cardNames(target)).toHaveLength(3);
  setSource("__saved__"); await settle();
  expect(target.textContent).toContain("Checking saved library membership");
  setSource("subsonic"); await settle();
  failFirst(new Error("old scan failed")); await settle();
  expect(cardNames(target)).toEqual(["Johann Sebastian Bach", "Wolfgang Amadeus Mozart"]);
  expect(target.querySelector('[role="alert"]')).toBeNull();
  setSource("__saved__"); await settle();
  expect(cardNames(target)).toEqual(["Johann Sebastian Bach", "Ludwig van Beethoven"]);
  setSource(""); await settle();
  setSource("__saved__"); await settle();
  expect(attempts).toBe(2);
  expect(cardNames(target)).toHaveLength(2);
  window.dispatchEvent(new Event("library-changed")); await settle();
  expect(attempts).toBe(3);
});

const privateFailure = "sqlite: /home/synthetic/private/library.db token=fixture-private-sentinel";

it("reports a fixed membership failure and retries the active Local selection", async () => {
  let attempts = 0;
  const rows = [titled[0], tagged[0]];
  const call = vi.fn<ComposerCall>(async (command, args) => {
    if (command !== "list_tracks_page") return null;
    if (args?.provider !== "saved") return { tracks: rows, total: rows.length };
    if (++attempts === 1) throw new Error(privateFailure);
    return { tracks: [titled[0], tagged[0]], total: 2 };
  });
  const { target } = await render({ entitySource: "__saved__" }, rows, call);
  expect(target.querySelector('[role="alert"] .page-error-message')?.textContent).toBe("Could not check saved library membership.");
  expect(target.textContent).not.toContain("fixture-private-sentinel");
  expect(target.textContent).not.toContain("/home/synthetic/private/library.db");
  expect(cardNames(target)).toEqual([]);
  [...target.querySelectorAll("button")].find(button => button.textContent === "Retry")!.click();
  await settle();
  expect(target.querySelector('[role="alert"]')).toBeNull();
  expect(cardNames(target)).toEqual(["Johann Sebastian Bach", "Ludwig van Beethoven"]);
});

it("keeps an active Local filter's refresh failure private and retries the base load", async () => {
  const rows = [titled[0], tagged[0]];
  let baseReads = 0;
  let savedReads = 0;
  const call = vi.fn<ComposerCall>(async (command, args) => {
    if (command !== "list_tracks_page") return null;
    if (args?.provider === "saved") savedReads++;
    else if (++baseReads === 2) throw privateFailure;
    return { tracks: rows, total: rows.length };
  });
  const { target } = await render({ entitySource: "__saved__" }, rows, call);
  expect(savedReads).toBe(1);
  window.dispatchEvent(new Event("library-changed"));
  await settle();
  expect(target.querySelector('[role="alert"] .page-error-message')?.textContent).toBe("Could not load composers.");
  expect(target.textContent).not.toContain("fixture-private-sentinel");
  expect(target.textContent).not.toContain("/home/synthetic/private/library.db");
  expect(savedReads).toBe(1);
  [...target.querySelectorAll("button")].find(button => button.textContent === "Retry")!.click();
  await settle();
  expect(target.querySelector('[role="alert"]')).toBeNull();
  expect(baseReads).toBe(3);
  expect(savedReads).toBe(2);
  expect(cardNames(target)).toHaveLength(2);
});

it.each([false, true])("uses canonical Added from only when enabled (%s)", async enabled => {
  const rows = [
    { ...titled[0], provider: "import", provenance: { catalogProvider: "musicbrainz" } },
    { ...titled[4], provider: "import" },
  ];
  const call = vi.fn<ComposerCall>(async command => command === "list_tracks_page"
    ? { tracks: rows, total: rows.length } : null);
  const { target } = await render({ entityAddedFrom: "musicbrainz" }, rows, call, enabled);
  const origin = target.querySelector('[aria-label="Added from"]');
  expect(Boolean(origin)).toBe(enabled);
  if (enabled) expect(origin?.textContent).toContain("Browser import");
  expect(cardNames(target)).toEqual(enabled
    ? ["Johann Sebastian Bach"] : ["Johann Sebastian Bach", "Wolfgang Amadeus Mozart"]);
  expect(call.mock.calls.filter(([command]) => command === "list_tracks_page")).toHaveLength(1);
});

it("keeps a title-only composer visible while resolving its portrait identity", async () => {
  const visible = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  try {
    const rows = titled.slice(0, 2);
    const call = vi.fn(async (command: string) => {
      if (command === "list_tracks_page") return { tracks: rows, total: rows.length };
      if (command === "resolve_classical_work_composer") return mbid(9);
      return null;
    });
    const { target } = await render({ artistLayout: "grid" }, rows, call);
    expect(cardNames(target)).toEqual(["Johann Sebastian Bach"]);
    expect(target.querySelector(".monogram")).not.toBeNull();
    await vi.waitFor(() => expect(target.querySelector(".monogram")).toBeNull(), { timeout: 2000 });
    expect(call).toHaveBeenCalledWith("resolve_classical_work_composer", expect.objectContaining({
      composer: "Johann Sebastian Bach", catalogue: "bwv 1007",
    }));
    expect(target.querySelector(".composer-card")?.textContent).toContain("1 work · 1 recording");
  } finally {
    visible.mockRestore();
  }
});

it("resolves distinct work credits after the first composer link is found", async () => {
  const visible = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  try {
    const rows = tagged.map((track, index) => ({ ...track, provenance: {
      source: "local file tags",
      embeddedClassical: { version: 1, work: `Sonata, Op. ${index + 2}`, composers: ["Beethoven"] },
    } }));
    const call = vi.fn(async (command: string) => {
      if (command === "list_tracks_page") return { tracks: rows, total: rows.length };
      if (command === "resolve_classical_work_composer") return mbid(9);
      return null;
    });
    const { target } = await render({}, rows, call);
    await vi.waitFor(() => expect(call.mock.calls.filter(([command]) => command === "resolve_classical_work_composer")).toHaveLength(2), { timeout: 3200 });
    await tick();
    expect(cardNames(target)).toEqual(["Ludwig van Beethoven"]);
    expect(target.querySelector(".composer-card")?.textContent).toContain("2 works · 2 recordings");
    expect(target.querySelector(".monogram")).toBeNull();
  } finally {
    visible.mockRestore();
  }
}, 5000);

it("reuses the loaded index between visits and reloads after a library change", async () => {
  const reads = (call: ReturnType<typeof vi.fn>) => call.mock.calls.filter(([command]) => command === "list_tracks_page").length;
  const first = await render();
  expect(reads(first.call)).toBe(1);
  await unmount(instance); instance = undefined; document.body.innerHTML = "";
  const second = await render({}, [], first.call);
  expect(reads(first.call)).toBe(1);
  expect(cardNames(second.target)).toHaveLength(3);
  window.dispatchEvent(new Event("library-changed"));
  await settle();
  expect(reads(first.call)).toBe(2);
});

it("opens a composer like an artist, with provider links and works in catalogue order", async () => {
  const { target, onNavigate, onOpenComposerArtist, onStateChange } = await render({ composerKey: "bach" });
  expect(target.querySelector(".artist-name")?.textContent).toBe("Johann Sebastian Bach");
  expect(target.querySelector(".composer-counts")?.textContent).toContain("3 works · 4 recordings");
  expect([...target.querySelectorAll(".work-row strong")].map(node => node.textContent)).toEqual([
    "Partita No. 2 in D Minor, BWV 1004", "Cello Suite No. 1 in G Major, BWV 1007", "Cello Suite No. 2 in D Minor, BWV 1008",
  ]);
  expect(target.querySelectorAll(".work-row")[1]!.textContent).toContain("BWV 1007 · Suite · G major");
  expect(target.querySelectorAll(".work-row")[1]!.textContent).toContain("2 recordings");
  const forms = [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Filter by form"] button')];
  expect(forms.map(button => button.textContent)).toEqual(["All forms", "Partita", "Suite"]);
  forms[2]!.click();
  expect(onStateChange).toHaveBeenCalledWith(expect.objectContaining({ classicalForm: "Suite" }));
  target.querySelector<HTMLButtonElement>('[aria-label="Open Johann Sebastian Bach on MusicBrainz"]')!.click();
  expect(onOpenComposerArtist).toHaveBeenCalledWith("Johann Sebastian Bach", "musicbrainz", { musicbrainz: mbid(9) });
  target.querySelector<HTMLButtonElement>('[aria-label="Open Johann Sebastian Bach on Spotify"]')!.click();
  expect(onOpenComposerArtist).toHaveBeenLastCalledWith("Johann Sebastian Bach", "spotify", { spotify: null });
  target.querySelectorAll<HTMLButtonElement>(".work-row")[1]!.click();
  expect(onNavigate).toHaveBeenCalledWith(expect.objectContaining({ workKey: "bach|c:bwv 1007" }));
});

it("lists one recording per performance, fullest first, and plays a recording or a movement within it", async () => {
  const { target, onPlay } = await render({ composerKey: "bach", workKey: "bach|c:bwv 1007" });
  expect(target.querySelector(".work-catalogue")?.textContent).toBe("BWV 1007 · Suite · G major");
  expect([...target.querySelectorAll(".work-movements li")].map(node => node.textContent)).toEqual(["I. Prélude", "II. Allemande"]);
  const rows = [...target.querySelectorAll(".recording-row")];
  expect(rows.map(row => row.querySelector("summary strong")?.textContent)).toEqual(["Yo-Yo Ma", "Mischa Maisky"]);
  expect(rows[0]!.querySelector(".recording-badge")?.textContent).toBe("2 movements");
  expect(rows[1]!.querySelector(".recording-badge")?.textContent).toBe("1 of 2 movements");
  rows[0]!.querySelector<HTMLButtonElement>('[aria-label="Play recording: Yo-Yo Ma — Suites"]')!.click();
  await tick();
  expect(onPlay).toHaveBeenCalledWith(titled[1], [titled[1], titled[0]], 0);
  const movements = [...rows[0]!.querySelectorAll<HTMLButtonElement>(".track-title")];
  expect(movements.map(button => button.textContent?.trim())).toEqual(["I. Prélude", "II. Allemande"]);
  movements[1]!.click();
  await tick();
  expect(onPlay).toHaveBeenLastCalledWith(titled[0], [titled[1], titled[0]], 1);
});

it("marks a recording complete when tags state every movement", async () => {
  const { target, onPlay } = await render({ workKey: "ludwig van beethoven|c:op 2" });
  expect(target.querySelector(".composer-link")?.textContent).toBe("Ludwig van Beethoven");
  const row = target.querySelector(".recording-row")!;
  expect(row.querySelector(".recording-badge")?.textContent).toBe("Complete");
  row.querySelector<HTMLButtonElement>(".icon-action.play")!.click();
  await tick();
  expect(onPlay).toHaveBeenCalledWith(tagged[0], tagged, 0);
});

it("explains how works are recognised when none are saved", async () => {
  const { target } = await render({}, []);
  expect(target.textContent).toContain("catalogue number");
  expect(target.textContent).toContain("MusicBrainz");
});

const menuLabels = () => [...document.querySelectorAll(".track-menu button")].map(button => button.textContent?.trim());

const stubDialog = () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.setAttribute("open", ""); } });
  Object.defineProperty(HTMLDialogElement.prototype, "close", { configurable: true, value(this: HTMLDialogElement) { this.removeAttribute("open"); } });
};
it("gives a recording row the shared track menu applied to all its movements, with a recording note", async () => {
  stubDialog();
  const onFavorite = vi.fn(), onAddSelectedToPlaylist = vi.fn(), onQueueRecordings = vi.fn(), onDownloadTracks = vi.fn();
  extra = { trackActions: { onFavorite, onAddSelectedToPlaylist }, props: { onQueueRecordings, onDownloadTracks } };
  const { target, onPlay } = await render({ composerKey: "bach", workKey: "bach|c:bwv 1007" });
  const more = [...target.querySelectorAll<HTMLButtonElement>(".recording-row > .icon-action")].find(button => button.getAttribute("aria-label")?.startsWith("More actions for"))!;
  more.click(); await settle();
  // The same action vocabulary as a Library track row (TrackMenu), not a separate hand-built menu.
  expect(menuLabels()).toEqual(expect.arrayContaining(
    ["Play", "Play next", "Add to queue", "Add to playlist…", "Add to Liked Songs", "Download…", "Add note…"]));
  const click = (label: string) => { [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find(button => button.textContent?.trim() === label)!.click(); };
  click("Add to queue"); await settle();
  expect(onQueueRecordings).toHaveBeenCalledWith(expect.any(Array), "append");
  expect(onQueueRecordings.mock.calls[0]![0].length).toBeGreaterThan(1);
  more.click(); await settle(); click("Add to playlist…");
  expect(onAddSelectedToPlaylist.mock.calls[0]![0].length).toBeGreaterThan(1);
  more.click(); await settle(); click("Add to Liked Songs");
  expect(onFavorite).toHaveBeenCalledTimes(onAddSelectedToPlaylist.mock.calls[0]![0].length);
  more.click(); await settle(); click("Play");
  expect(onPlay).toHaveBeenCalled();
});

it("opens the host's shared track menu from a movement row, including right-click", async () => {
  const onContext = vi.fn();
  extra = { trackActions: { onContext } };
  const { target } = await render({ composerKey: "bach", workKey: "bach|c:bwv 1007" });
  target.querySelector("details")!.setAttribute("open", "");
  await settle();
  const row = target.querySelector<HTMLElement>(".recording-row li")!;
  row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  expect(onContext).toHaveBeenCalledTimes(1);
  row.querySelector<HTMLButtonElement>(".row-more")!.click();
  expect(onContext).toHaveBeenCalledTimes(2);
});

it("sorts, filters availability and sets card options through the unified panel", async () => {
  const { target, onStateChange } = await render();
  const radio = (label: string) => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Sort by"] [role="radio"]')].find(button => button.textContent?.startsWith(label))!;
  radio("Recordings").click();
  expect(onStateChange).toHaveBeenCalledWith(expect.objectContaining({ classicalSort: "recordings" }));
  [...target.querySelectorAll<HTMLButtonElement>(".fp-chip")].find(button => button.textContent === "Downloaded")!.click();
  expect(onStateChange).toHaveBeenCalledWith(expect.objectContaining({ availability: "local" }));
  expect([...target.querySelectorAll(".fp-chip")].some(button => button.textContent === "Detailed cards")).toBe(true);
});

it("takes initials from the surname, not a generational suffix", async () => {
  const rows = ["Johann Strauss I", "Johann Strauss II", "Carl Michael Ziehrer Jr."].map((composer, n): Track => ({
    ...tagged[0]!, id: `local:suffix${n}`, providerId: `suffix${n}`, sourceUrl: `local:suffix${n}`,
    provenance: { source: "local file tags", embeddedClassical: { version: 1, work: `Waltz ${n}`, composers: [composer] } },
  }));
  const { target } = await render({}, rows);
  expect(cardNames(target)).toHaveLength(3);
  const icons = [...target.querySelectorAll(".composer-card")].map(card => card.textContent!.match(/JS|JI|CZ|CJ/)?.[0]);
  expect(icons.sort()).toEqual(["CZ", "JS", "JS"]);
});
