// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Use the browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Same runtime in components.
vi.mock("svelte", async () => import("../node_modules/svelte/src/index-client.js"));
import { setTransport, transport } from "./lib/transport";
import { HttpTransport } from "./lib/http-transport";
import { webDevice } from "./lib/web-device.svelte";
import { rememberParty } from "./lib/party";
import { GuestStore } from "./lib/guest-store";
import App from "./App.svelte";
// The panels App loads on first use. Compiling one takes about a second, which is all that a wait here allows.
import "./LyricsPanel.svelte";
import scenes from "../scripts/dev/ui-audit.scenes.json";

const previous = transport();
let cleanup: (() => Promise<void>) | undefined;
afterEach(async () => {
  await cleanup?.();
  cleanup = undefined;
  webDevice.detach();
  setTransport(previous);
  document.body.innerHTML = "";
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("uses only the party session for search, playback, history and ownership on the normal queue", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("crypto", { getRandomValues: crypto.getRandomValues.bind(crypto) });
  const audio = vi.fn();
  vi.stubGlobal("Audio", audio);
  const track = { id: "deezer:1", provider: "deezer", title: "First", artist: "Band" };
  rememberParty("Previous party", [{ ...track, addedBy: "Ann" }]);
  const item = { entryId: "a", track, addedBy: "Ann", own: true };
  const view = {
    active: true, partyName: "Test party", status: "playing",
    nowPlaying: { ...item, duration: 180, position: 17 },
    queue: [{ ...item, entryId: "b", own: false }, { ...item, entryId: "c" }],
    skip: { mode: "vote", votes: 2, needed: 3 },
    you: { name: "Ann", votedToSkip: false, canAdd: true, queued: 1, limit: 3, nextAddInSeconds: 0 },
    capabilities: { version: 1, playlists: 2, savedLibrary: true, sources: ["deezer", "discogs"], add: true, pause: true, skip: "vote", removeOwn: true, lyrics: true, catalogPages: true },
  };
  const artist = { provider: "discogs", id: "42" };
  const release = { release: { provider: "discogs", id: "123" }, title: "Second album", sourceUrl: "https://www.discogs.com/release/123",
    format: "Vinyl, LP, Album", tracks: [], credits: [{ name: "Band", artist, role: "artist credit", sourceUrl: "https://www.discogs.com/artist/42" }] };
  let finishCatalog!: () => void;
  const catalog = new Promise<void>(done => finishCatalog = done);
  let offline = false;
  const sent: { name: string; arguments: Record<string, unknown> }[] = [];
  const http = new HttpTransport({ guest: true, fetch: async (_url, init) => {
    const request = JSON.parse(String(init?.body ?? "{}"));
    sent.push(request);
    if (offline && request.name === "get_party_state") throw new Error("offline");
    if (request.name === "search_source" && request.arguments.sourceIds[0] === "discogs") await catalog;
    if (request.name === "party_vote_skip") view.you.votedToSkip = true;
    const result = request.name === "get_party_state" ? view :
      request.name === "list_collections" ? [] : request.name === "ui_list_tracks_page" ? { tracks: [{ ...track, id: "local:1", title: "Shared song", provider: "local", providerId: "1", provenance: {} }], total: 1 } :
      request.name === "get_lyrics" ? { status: "unavailable", provider: "lrclib" } :
      request.name === "party_control" ? { partyId: "party", revision: 4 } :
      request.name === "get_artist_profile" ? { artist: { artist, name: "Band", sourceUrl: release.credits[0]!.sourceUrl },
        biography: "Fixture biography", genres: [], tags: [], sourceTags: [], aliases: [], links: [], topTracks: [],
        releases: { artist, items: [], warnings: [] }, discogsAvailable: false, lastfmAvailable: false, sourceCoverage: [], warnings: [] } :
      request.name === "get_artist_collaborations" || request.name === "get_artist_tracks" || request.name === "get_artist_releases" ? { artist, items: [], warnings: [] } :
      request.name === "get_release_tracks" ? { tracks: [{ ...track, providerId: "1", provenance: {}, title: "Album song" }], total: 1 } :
      request.name === "get_release_editions" ? [] :
      request.name === "search_source" && request.arguments.sourceIds[0] === "discogs" ? { sourceId: "discogs", complete: true,
        results: [{ id: "discogs:123", kind: "album", sourceId: "discogs", title: release.title, url: release.sourceUrl, data: release }] } :
      request.name === "search_source" ? { results: [{ kind: "track", id: "2", sourceId: "deezer", title: "Second", track: { ...track, id: "deezer:2", title: "Second" } }] } : {};
    return Response.json({ structuredContent: { result } });
  } });
  const rust = import.meta.glob("../crates/burrata-daemon/src/party.rs", { query: "?raw", import: "default", eager: true });
  const policy = String(Object.values(rust)[0]);
  const allowed = new Set(["PARTY_GUEST_TOOLS", "PARTY_PAGES", "PARTY_LIBRARY_TOOLS"].flatMap(name =>
    policy.split("const " + name + ":")[1]!.split("];")[0]!.match(/\w+(?="[,])/g) ?? []));
  expect(allowed.has("get_party_state")).toBe(true);
  const refused: string[] = [];
  const allows = http.allows.bind(http);
  vi.spyOn(http, "allows").mockImplementation(tool => {
    if (!allows(tool) || !allowed.has(tool)) refused.push(tool);
    return allows(tool);
  });
  vi.spyOn(await import("./lib/boot-address"), "takeBootAddress").mockReturnValueOnce("#/");
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  await vi.waitFor(() => expect(webDevice.partyView).toBeTruthy());
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  const button = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
  await vi.waitFor(() => expect(button(".party-vote")?.title).toContain("Vote to skip · 2 of 3"), { timeout: 5000 });
  expect(button(".party-vote").textContent?.trim()).toBe("2/3");
  expect(button(".party-vote svg")).toBeTruthy();
  expect(button(".party-vote").getAttribute("aria-pressed")).toBe("false");
  expect(button(".party-bar")).toBeNull();
  expect(button(".library-topbar .party-button + .header-settings")).toBeTruthy();
  expect(button("main .party-button")).toBeNull();
  vi.stubGlobal("innerWidth", 820);
  window.dispatchEvent(new Event("resize"));
  await vi.waitFor(() => expect(button("main > header > .party-button")).toBeTruthy());
  expect(button(".library-sidebar .party-button")).toBeNull();
  vi.stubGlobal("innerWidth", 1200);
  window.dispatchEvent(new Event("resize"));
  await vi.waitFor(() => expect(button(".library-topbar .party-button")).toBeTruthy());
  expect(button("main").style.getPropertyValue("--party-bar-height")).toBe("0px");
  button('.library-topbar [aria-label="Party"]').click();
  await vi.waitFor(() => expect(button("dialog h3")?.textContent).toBe("Party"));
  expect(button("dialog .party-name").textContent).toBe("Test party");
  expect(button("dialog .actions").textContent).toContain("1 of 3 queued");
  await vi.waitFor(() => expect(button("dialog .actions button")?.textContent).toBe("Ann"));
  button("dialog .actions button").click();
  await vi.waitFor(() => expect(document.querySelector<HTMLInputElement>('dialog [aria-label="Your name"]')?.value).toBe("Ann"));
  button('dialog [aria-label="Close"]').click();
  await vi.waitFor(() => expect(button(".player .player-track-title").textContent).toContain("First"));
  await vi.waitFor(() => expect(button('.track-title[title="Add to party queue"]')?.textContent).toContain("Shared song"), { timeout: 5000 });
  expect([...refused, ...sent.map(row => row.name).filter(name => !allowed.has(name))]).toEqual([]);
  vi.mocked(http.allows).mockRestore();
  expect(button(".player-scrubber progress")).toBeTruthy();
  expect(button(".player-scrubber input")).toBeNull();
  expect(button(".collection-play, .collection-shuffle")).toBeNull();
  button(".play-button").click();
  await vi.waitFor(() => expect(sent).toContainEqual({ name: "party_set_paused", arguments: { paused: true } }));
  await vi.waitFor(() => expect(button(".party-vote")).toBeTruthy());
  button(".party-vote").click();
  await vi.waitFor(() => expect(button(".party-vote")?.disabled).toBe(true));
  expect(button(".party-vote").getAttribute("aria-pressed")).toBe("true");
  expect(button(".party-vote").title).toBe("Voted · 2 of 3");
  button(".queue-toggle").click();
  await vi.waitFor(() => expect(button('[aria-label="Remove First"]')).toBeTruthy());
  expect(document.querySelectorAll('[aria-label="Remove First"]')).toHaveLength(1);
  expect(button(".party-remove svg")).toBeTruthy();
  expect(document.querySelector(".queue-drag-select, .clear-queue")).toBeNull();
  button('[aria-label="Remove First"]').click();
  await vi.waitFor(() => expect(sent).toContainEqual({ name: "party_control", arguments: { action: "removeOwn", entryId: "c", partyId: "party", revision: 4 } }));
  button('[aria-label="Close playback queue"]').click();
  button('.library-sidebar [aria-label="Search"]').click();
  const input = () => document.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
  await vi.waitFor(() => expect(input()).toBeTruthy(), { timeout: 5000 });
  input().value = "Second";
  input().dispatchEvent(new Event("input", { bubbles: true }));
  await Promise.resolve();
  button("form.search-form").dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(button(".result-row .track-title")?.title).toBe("Add to party queue"));
  expect(sent.find(row => row.name === "search_source")?.arguments.kinds).toEqual(["track", "artist", "album"]);
  expect(button('[aria-label="Open album: Second album"]')).toBeNull();
  finishCatalog();
  button(".result-row .track-title").click();
  await vi.waitFor(() => expect(sent).toContainEqual({ name: "party_add_to_queue", arguments: { trackId: "deezer:2" } }));
  expect(new GuestStore(localStorage, "fixture").history().map(row => row.track?.provenance)).toEqual([{ partyName: "Test party" }]);
  await vi.waitFor(() => expect(webDevice.partyBusy).toBe(false));
  await vi.waitFor(() => expect(button('[aria-label="Open album: Second album"]')).toBeTruthy());
  button('[aria-label="Open album: Second album"]').click();
  await vi.waitFor(() => expect(button('[aria-label="Release tracks"] .track-title')?.textContent).toContain("Album song"));
  expect(button('[aria-label="Release tracks"] .track-title').title).toBe("Add to party queue");
  expect(button(".collection-play, .collection-shuffle")).toBeNull();
  button(".album-artist-link").click();
  await vi.waitFor(() => expect(button(".artist-page")?.textContent).toContain("Fixture biography"), { timeout: 4000 });
  // A party guest has no Concerts: no tab to fail, and Relisten is not asked.
  expect(button('[data-testid="artist-tab-concerts"]')).toBeNull();
  expect(sent.map(row => row.name)).not.toContain("search_live_artists");
  expect(button(".collection-play, .collection-shuffle")).toBeNull();
  offline = true;
  await webDevice.party!.refresh();
  expect(webDevice.party!.actions).toEqual({});
  expect(button(".artist-page")?.textContent).toContain("Fixture biography");
  offline = false;
  await webDevice.party!.refresh();
  expect(button(".artist-page")?.textContent).toContain("Fixture biography");
  button('[aria-label="Open fullscreen lyrics"]').click();
  await vi.waitFor(() => expect(sent.find(call => call.name === "get_lyrics")?.arguments.visibleTrack).toMatchObject({ trackId: track.id, durationSeconds: 180 }));
  view.capabilities.playlists = 0;
  view.capabilities.lyrics = view.capabilities.savedLibrary = view.capabilities.catalogPages = false;
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(button('.lyrics-panel, [aria-label="Open fullscreen lyrics"], .result-row, .artist-page, .collection-play')).toBeNull());
  expect(http.allows("get_artist_profile")).toBe(false);
  expect(http.allows("get_release_tracks")).toBe(false);
  expect(http.allows("lookup_dictionary_word")).toBe(false);
  expect(http.allows("ui_list_tracks_page")).toBe(false);
  const history = () => [...document.querySelectorAll<HTMLButtonElement>("button.playlist-card, .built-in-playlists button")].find(item => item.querySelector("strong")?.textContent === "History");
  await vi.waitFor(() => expect(history()).toBeTruthy());
  history()!.click();
  await vi.waitFor(() => expect(button(".history-page")?.textContent).toContain("Party · Test party"));
  expect(audio).not.toHaveBeenCalled();
  expect(sent.map(row => row.name).filter(name => !["list_collections", "get_party_state", "ui_list_tracks_page", "party_set_paused", "get_lyrics", "party_vote_skip", "party_control", "search_source", "party_add_to_queue", "catalog_artist_suggestions", "get_release_tracks", "get_release_editions", "catalog_search_release_links",
    "get_artist_profile", "get_artist_releases", "get_artist_tracks", "get_artist_artwork", "get_artist_collaborations", "catalog_artist_crosswalk"].includes(name))).toEqual([]);
  // A party listener's history is their own: a press on it never asks the host to play the host's.
  for (const control of document.querySelectorAll<HTMLButtonElement>('.history-page button[aria-label^="Play"], .history-page button[aria-label^="Shuffle"]')) control.click();
  await new Promise(resolve => setTimeout(resolve));
  expect(sent.filter(row => row.name === "playback_command" || JSON.stringify(row).includes("fromView"))).toEqual([]);
  view.active = false;
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(document.body.textContent).toContain("The party has ended."));
  expect(button(".party-vote")).toBeNull();
  expect(document.body.textContent).not.toContain("Save this party's playlist");
  expect(http.allows("party_add_to_queue")).toBe(false);
}, 15000);

it("freezes controls offline, recovers on focus and saves only the heard playlist after end", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.spyOn(await import("./lib/phone.svelte"), "isPhone").mockReturnValue(true);
  vi.stubGlobal("innerWidth", 390);
  const save = vi.spyOn(await import("./lib/save-text-file"), "saveTextFile").mockResolvedValue(null);
  const track = { id: "local:1", title: "Sea", artist: "Wave" };
  const view = { active: true, partyName: "Night", status: "paused",
    nowPlaying: { entryId: "a", track, addedBy: "Host", pausedBy: "Ann" },
    history: [{ ...track, addedBy: "Jo\n#extra" }],
    capabilities: { version: 1, skip: "direct", sources: [], pause: false } };
  let offline = false;
  const http = new HttpTransport({ guest: true, fetch: async () => {
    if (offline) throw new Error("offline");
    return Response.json({ structuredContent: { result: view } });
  } });
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  const skip = () => document.querySelector(".party-vote")?.getAttribute("aria-label");
  await vi.waitFor(() => expect(skip()).toContain("Skip"));
  document.querySelector<HTMLButtonElement>(".party-button")!.click();
  await vi.waitFor(() => expect(document.querySelector("dialog")?.textContent).toContain("Paused by Ann"));
  document.querySelector<HTMLButtonElement>('dialog [aria-label="Close"]')!.click();
  document.querySelector<HTMLElement>(".now-playing-open")!.click();
  await vi.waitFor(() => expect(document.querySelector(".party-button")).toBeNull());
  expect(document.querySelector(".phone-np .player-scrubber progress")).toBeTruthy();
  expect(document.querySelector(".party-vote span")).toBeNull();
  const forbidden = scenes.find(scene => scene.name === "party-guest-off")!.expectAbsent!;
  expect(document.querySelector(forbidden)).toBe(document.querySelector(".party-vote"));
  view.capabilities.skip = "off";
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(skip()).toBeFalsy());
  expect(document.querySelector(forbidden)).toBeNull();
  document.querySelector<HTMLButtonElement>('[aria-label="Close Now Playing"]')!.click();
  await vi.waitFor(() => expect(document.querySelector(".party-button")).toBeTruthy());
  view.capabilities.skip = "direct";
  offline = true;
  await webDevice.party!.refresh();
  expect(document.querySelector(".party-bar")).toBeNull();
  await vi.waitFor(() => expect(document.querySelector(".party-bar")?.textContent).toContain("Connecting to the party…"), { timeout: 3500 });
  expect(document.body.textContent).not.toContain("has not shared");
  expect(skip()).toBeFalsy();
  offline = false;
  window.dispatchEvent(new Event("focus"));
  await vi.waitFor(() => expect(skip()).toContain("Skip"));
  expect(document.querySelector(".party-bar")).toBeNull();
  view.active = false;
  await webDevice.party!.refresh();
  const exportButton = () => [...document.querySelectorAll("button")].find(b => b.textContent === "Save this party's playlist");
  await vi.waitFor(() => expect(exportButton()).toBeTruthy());
  expect(document.querySelector("footer.player, .library-sidebar, .party-session")).toBeNull();
  expect(document.querySelector(".party-ended")?.textContent).toContain("Guest access");
  exportButton()!.click();
  await vi.waitFor(() => expect(save).toHaveBeenCalledWith(expect.stringMatching(/^Night .*m3u8$/), expect.stringContaining("Wave - Sea (added by Jo #extra)"), "audio/x-mpegurl"));
  const reload = vi.fn();
  vi.stubGlobal("location", { reload });
  const replace = vi.spyOn(history, "replaceState").mockImplementation(() => {});
  document.querySelector<HTMLButtonElement>(".party-ended button:nth-of-type(2)")!.click();
  expect(replace).toHaveBeenCalledWith(null, "", "#guest");
  expect(reload).toHaveBeenCalledOnce();
  save.mockRestore();
});

it("restores a party search on hard reload after a slow first grant", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  const boot = vi.spyOn(await import("./lib/boot-address"), "takeBootAddress").mockReturnValueOnce("#/search/Glass");
  let ready!: () => void;
  const grant = new Promise<void>(resolve => ready = resolve);
  const sources: string[] = [];
  const http = new HttpTransport({ guest: true, fetch: async (_url, init) => {
    const request = JSON.parse(String(init?.body));
    if (request.name === "get_party_state") {
      await grant;
      return Response.json({ structuredContent: { result: { active: true, capabilities: { version: 1, sources: ["deezer"] } } } });
    }
    if (request.name === "search_source") sources.push(...request.arguments.sourceIds);
    return Response.json({ structuredContent: { result: { results: [], complete: true } } });
  } });
  // Observe attempts before the transport can catch a refusal and return local lists.
  const calls = vi.spyOn(http as unknown as { invoke(name: string): Promise<unknown> }, "invoke");
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  boot.mockRestore();
  expect(document.querySelector(".party-bar")).toBeNull();
  await vi.waitFor(() => expect(document.querySelector(".party-bar")?.textContent).toContain("Connecting to the party…"), { timeout: 3500 });
  expect(document.body.textContent).not.toContain("has not shared");
  expect(sources).toEqual([]);
  const smoke = import.meta.glob("../scripts/dev/party-plain-http-check.mjs", { query: "?raw", import: "default", eager: true });
  const selector = String(Object.values(smoke)[0]).match(/party-join.*?\r?\n  await waitFor\("!!document.querySelector\('([^']+)'\)/)?.[1];
  expect(selector).toBeTruthy();
  expect(document.querySelector(".party-button")).toBeTruthy();
  expect(document.querySelector(selector!)).toBeNull();
  ready();
  await vi.waitFor(() => expect(document.querySelector(selector!)).toBeTruthy());
  await vi.waitFor(() => expect(sources).toEqual(["deezer"]), { timeout: 4000 });
  expect(document.querySelector<HTMLInputElement>(".search-form input")?.value).toBe("Glass");
  expect(calls.mock.calls.map(([name]) => name).filter(name => !http.allows(name))).toEqual([]);
});

it("opens the shared playlist list on a phone when the grant arrives before mount", async () => {
  vi.spyOn((await import("./lib/guest-playlists")).getGuestPlaylistStore(), "list").mockResolvedValue([]);
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.spyOn(await import("./lib/phone.svelte"), "isPhone").mockReturnValue(true);
  let grantRevision = 0;
  vi.stubGlobal("innerWidth", 390);
  vi.spyOn(await import("./lib/boot-address"), "takeBootAddress").mockReturnValueOnce("#/library/playlists");
  const http = new HttpTransport({ guest: true, fetch: async (_url, init) => {
    const { name } = JSON.parse(String(init?.body));
    const result = name === "get_party_state" ? { active: true, grantRevision, capabilities: { version: 1, savedLibrary: true, playlists: 1 } }
      : name === "list_collections" ? [{ id: String(grantRevision), name: grantRevision ? "In the hills" : "By the water", trackCount: 12 }] : { tracks: [], total: 0 };
    return Response.json({ structuredContent: { result } });
  } });
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  await vi.waitFor(() => expect(webDevice.partyView).toBeTruthy());
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  await vi.waitFor(() => expect(document.querySelector(".phone-playlists-page")?.textContent).toContain("By the water"));
  expect(document.querySelector(".phone-library-home")).toBeNull();
  expect(document.querySelector(".phone-playlists-header .party-button")).toBeTruthy();
  grantRevision++;
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(document.querySelector(".phone-playlists-page")?.textContent).toContain("In the hills"));
  expect(document.body.textContent).not.toContain("By the water");
  const playlist = [...document.querySelectorAll<HTMLButtonElement>(".phone-playlist-row .phone-row-main")].find(row => row.textContent?.includes("In the hills"));
  playlist!.click();
  await vi.waitFor(() => expect(document.querySelector(".playlist-header .hero-back .mobile-list-back ~ .party-button")).toBeTruthy());
  expect(document.querySelector(".playlist-scroll-search[data-hero-row] .party-button")).toBeTruthy();
  document.querySelector<HTMLButtonElement>(".playlist-header .mobile-list-back")!.click();
  await vi.waitFor(() => expect(document.querySelector(".phone-playlists-header .party-button")).toBeTruthy());
  // The playlists section stays mounted beneath Library home.
  document.querySelector<HTMLButtonElement>('.phone-tabs [aria-label="Library"]')!.click();
  await vi.waitFor(() => expect(document.querySelector(".phone-home-header .phone-home-settings")).toBeTruthy());
  expect(document.querySelector(".phone-home-header .party-button + .phone-home-settings")).toBeTruthy();
  expect(document.querySelectorAll(".party-button")).toHaveLength(1);
});

it("keeps the unlocked speaker through requests, the sheet, a dropped connection and navigation", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.spyOn(await import("./lib/boot-address"), "takeBootAddress").mockReturnValueOnce("#/");
  const { SingleStream } = await import("./lib/browser-audio");
  const audio = document.createElement("audio");
  audio.play = vi.fn(async () => {});
  audio.pause = vi.fn();
  audio.load = vi.fn();
  const stream = new SingleStream(() => audio);
  const unlock = vi.spyOn(SingleStream, "unlock").mockReturnValue({ stream, ready: Promise.resolve() });
  const dispose = vi.spyOn(stream, "dispose");
  const roles = { isHost: true, isSpeaker: true, speakerName: "Ann", pending: false };
  const view = { active: true, partyName: "Night", roles, speakerAvailable: true, status: "playing",
    nowPlaying: { entryId: "a", track: { id: "local:1", title: "Sea", artist: "Wave" } },
    capabilities: { version: 1, sources: ["deezer"], manageParty: true } };
  let offline = false;
  const http = new HttpTransport({ guest: true, fetch: async (_url, init) => {
    const { name } = JSON.parse(String(init?.body));
    if (offline && name === "get_party_state") throw new Error("offline");
    const result = name === "get_party_state" ? view : name === "party_control" ? {
      ...roles, partyId: "p", revision: 1, output: { remote: true }, playback: view,
      request: "b", members: [{ id: "b", name: "Jo" }],
    } : {};
    return Response.json({ structuredContent: { result } });
  } });
  vi.spyOn(http, "signStream").mockResolvedValue({ url: "/fixture", expiresInSeconds: 60 });
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  await vi.waitFor(() => expect(webDevice.partyView).toBeTruthy());
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  const button = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
  await vi.waitFor(() => expect(button(".party-bar button")?.textContent).toBe("Play party"));
  button(".party-bar button").click();
  await vi.waitFor(() => expect(button(".party-bar")).toBeNull());
  expect(audio.src).toContain("/fixture");
  expect(audio.muted).toBe(false);
  roles.pending = true;
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(button(".party-button.waiting")?.ariaLabel).toBe("Party, request waiting"));
  expect(button(".party-bar strong").textContent).toBe("Jo wants to be host.");
  button(".party-bar button").click();
  await vi.waitFor(() => expect(button("dialog h3")?.textContent).toBe("Party"));
  button('dialog [aria-label="Close"]').click();
  button('.party-bar [aria-label="Close"]').click();
  await vi.waitFor(() => expect(button(".party-bar")).toBeNull());
  expect(button(".party-button.waiting")).toBeTruthy();
  offline = true;
  await webDevice.party!.refresh();
  offline = false;
  await webDevice.party!.refresh();
  expect(button(".party-bar")).toBeNull();
  button('.library-sidebar [aria-label="Search"]').click();
  await vi.waitFor(() => expect(button(".search-form")).toBeTruthy(), { timeout: 5000 });
  expect(button(".party-button.waiting")).toBeTruthy();
  roles.pending = false;
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(button(".party-button")?.ariaLabel).toBe("Party"));
  expect(unlock).toHaveBeenCalledOnce();
  expect(dispose).not.toHaveBeenCalled();
  expect(stream.audio).toBe(audio);
  expect(audio.muted).toBe(false);
}, 12000);
