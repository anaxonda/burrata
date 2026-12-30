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

const previous = transport();
let cleanup: (() => Promise<void>) | undefined;
afterEach(async () => {
  await cleanup?.();
  cleanup = undefined;
  webDevice.detach();
  setTransport(previous);
  document.body.innerHTML = "";
  localStorage.clear();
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
    capabilities: { version: 1, savedLibrary: true, sources: ["deezer", "discogs"], add: true, pause: true, skip: "vote", removeOwn: true, lyrics: true, catalogPages: true },
  };
  const artist = { provider: "discogs", id: "42" };
  const release = { release: { provider: "discogs", id: "123" }, title: "Second album", sourceUrl: "https://www.discogs.com/release/123",
    format: "Vinyl, LP, Album", tracks: [], credits: [{ name: "Band", artist, role: "artist credit", sourceUrl: "https://www.discogs.com/artist/42" }] };
  let finishCatalog!: () => void;
  const catalog = new Promise<void>(done => finishCatalog = done);
  const sent: { name: string; arguments: Record<string, unknown> }[] = [];
  const http = new HttpTransport({ guest: true, fetch: async (_url, init) => {
    const request = JSON.parse(String(init?.body ?? "{}"));
    sent.push(request);
    if (request.name === "search_source" && request.arguments.sourceIds[0] === "discogs") await catalog;
    if (request.name === "party_vote_skip") view.you.votedToSkip = true;
    const result = request.name === "get_party_state" ? view :
      request.name === "ui_list_tracks_page" ? { tracks: [{ ...track, id: "local:1", title: "Shared song", provider: "local", providerId: "1", provenance: {} }], total: 1 } :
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
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  const button = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
  await vi.waitFor(() => expect(button(".party-vote")?.textContent).toContain("Vote to skip · 2 of 3"), { timeout: 5000 });
  expect(button(".party-session").textContent).toContain("1 of 3 queued");
  expect(button(".player .player-track-title").textContent).toContain("First");
  await vi.waitFor(() => expect(button('.track-title[title="Add to party queue"]')?.textContent).toContain("Shared song"), { timeout: 5000 });
  expect(button(".collection-play, .collection-shuffle")).toBeNull();
  button(".play-button").click();
  await vi.waitFor(() => expect(sent).toContainEqual({ name: "party_set_paused", arguments: { paused: true } }));
  await vi.waitFor(() => expect(button(".party-vote")).toBeTruthy());
  button(".party-vote").click();
  await vi.waitFor(() => expect(button(".party-vote")?.disabled).toBe(true));
  expect(button(".party-vote").textContent).toContain("Voted");
  button(".queue-toggle").click();
  await vi.waitFor(() => expect(button('[aria-label="Remove First"]')).toBeTruthy());
  expect(document.querySelectorAll('[aria-label="Remove First"]')).toHaveLength(1);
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
  expect(button(".collection-play, .collection-shuffle")).toBeNull();
  button('[aria-label="Open fullscreen lyrics"]').click();
  await vi.waitFor(() => expect(sent.find(call => call.name === "get_lyrics")?.arguments.visibleTrack).toMatchObject({ trackId: track.id, durationSeconds: 180 }));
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
  expect(sent.map(row => row.name).filter(name => !["get_party_state", "ui_list_tracks_page", "party_set_paused", "get_lyrics", "party_vote_skip", "party_control", "search_source", "party_add_to_queue", "catalog_artist_suggestions", "get_release_tracks", "get_release_editions", "catalog_search_release_links",
    "get_artist_profile", "get_artist_releases", "get_artist_tracks", "get_artist_artwork", "get_artist_collaborations", "catalog_artist_crosswalk"].includes(name))).toEqual([]);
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
  const skip = () => document.querySelector(".party-vote")?.textContent;
  await vi.waitFor(() => expect(skip()).toContain("Skip"));
  expect(document.body.textContent).toContain("Paused by Ann");
  offline = true;
  await webDevice.party!.refresh();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Connecting to the party"));
  expect(skip()).toBeFalsy();
  offline = false;
  window.dispatchEvent(new Event("focus"));
  await vi.waitFor(() => expect(skip()).toContain("Skip"));
  view.active = false;
  await webDevice.party!.refresh();
  const exportButton = () => [...document.querySelectorAll("button")].find(b => b.textContent === "Save this party's playlist");
  await vi.waitFor(() => expect(exportButton()).toBeTruthy());
  expect(document.querySelector("footer.player, .library-sidebar, .party-session")).toBeNull();
  exportButton()!.click();
  await vi.waitFor(() => expect(save).toHaveBeenCalledWith(expect.stringMatching(/^Night .*m3u8$/), expect.stringContaining("Wave - Sea (added by Jo #extra)"), "audio/x-mpegurl"));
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
  setTransport(http);
  webDevice.attachParty(http, "fixture", 60000);
  const app = mount(App, { target: document.body });
  cleanup = () => unmount(app);
  boot.mockRestore();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Connecting to the party"));
  expect(sources).toEqual([]);
  ready();
  await vi.waitFor(() => expect(sources).toEqual(["deezer"]), { timeout: 4000 });
  expect(document.querySelector<HTMLInputElement>(".search-form input")?.value).toBe("Glass");
});
