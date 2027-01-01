import { describe, expect, it, vi } from "vitest";
import { createGuestArtistSuggestions } from "./federated-artist-suggestions";
import { GUEST_SEARCH_SOURCES } from "./guest-search";
import { partyTools } from "./party-player";
import { pageCapabilities } from "./page-capabilities";
import { HttpTransport } from "./http-transport";
import { GUEST_TOOL_LISTS, LIBRARY_READ_TOOLS, NAMED_TRACK_TOOLS, NO_ARTIST_ALBUM, NO_ARTIST_LYRICS, SHARED_LIBRARY_TOOLS, refusedLocally } from "./guest-gate";
import { cleanErrorText, isSilentRefusal, NOT_SHARED_ACTION, NOT_SHARED_BACKGROUND } from "./not-shared";
import type { GuestSwitches } from "./my-permissions";

// The iPad guest from the live report: only Jellyfin shared, host playback off.
const jellyfinOnly: GuestSwitches = {
  library: { mode: "none" },
  libraryAccess: { jellyfin: true, savedLibrary: false, subsonic: false, playlists: { mode: "none" } },
  searchOnline: true, playback: "none", browserPlaylists: true, savePlaylistsOnServer: false, exportPlaylists: false,
  editPlaylists: { mode: "none" }, saveToDevice: true, downloadOnServer: false, canStartParty: true, spotify: "off", youtube: "off",
};

it("requires public search and the anchor provider for guest artist crosswalks", () => {
  const publicArtist = { artist: { provider: "musicbrainz", id: "mb" }, name: "Spotify Tribute" };
  const spotifyArtist = { artist: { provider: "spotify", id: "0123456789012345678901" } };
  const spotifyOnly = { ...jellyfinOnly, searchOnline: false, spotify: "search" } as const;
  expect(refusedLocally("catalog_artist_crosswalk", publicArtist, jellyfinOnly)).toBe(false);
  expect(refusedLocally("catalog_artist_crosswalk", spotifyArtist, jellyfinOnly)).toBe(true);
  expect(refusedLocally("catalog_artist_crosswalk", publicArtist, spotifyOnly)).toBe(true);
  expect(refusedLocally("catalog_artist_crosswalk", spotifyArtist, spotifyOnly)).toBe(true);
  expect(refusedLocally("catalog_artist_crosswalk", spotifyArtist, { ...spotifyOnly, searchOnline: true })).toBe(false);
});

it("exposes only public artist place tools to a guest with Search online", () => {
  const grant = { ...jellyfinOnly, libraryAccess: { ...jellyfinOnly.libraryAccess!, savedLibrary: true }, connectedServices: true };
  for (const tool of GUEST_TOOL_LISTS.ARTIST_PLACE_TOOLS) {
    expect(refusedLocally(tool, {}, grant), tool).toBe(false);
    expect(refusedLocally(tool, {}, { ...grant, searchOnline: false }), tool).toBe(true);
  }
  expect(refusedLocally("library_artists_by_area", { areaMbid: "00000000-0000-4000-8000-000000000081" }, grant)).toBe(true);
});


it("only sends regional song charts to a supporting host with Search online", async () => {
  const tool = "get_regional_song_chart";
  const args = { countryCode: "CL" };
  const fetchMock = vi.fn(async () => new Response(JSON.stringify({ structuredContent: { result: { countryCode: "CL" } } })));
  const http = new HttpTransport({ fetch: fetchMock, guest: true });
  http.setGuestPermissions(jellyfinOnly);
  http.setVisibleTools(["get_capabilities"]);
  expect(http.advertises(tool)).toBe(false);
  await expect(http.callTool(tool, args)).rejects.toThrow();
  http.setVisibleTools([tool]);
  http.setGuestPermissions({ ...jellyfinOnly, searchOnline: false });
  await expect(http.callTool(tool, args)).rejects.toThrow();
  const page = pageCapabilities("party", null);
  expect(partyTools({ ...page, catalogPages: true, library: true, sources: ["deezer"] })).not.toContain(tool);
  expect(fetchMock).not.toHaveBeenCalled();
  http.setGuestPermissions(jellyfinOnly);
  await expect(http.callTool(tool, args)).resolves.toEqual({ countryCode: "CL" });
  expect(fetchMock).toHaveBeenCalledTimes(1);
});

it("only asks for permitted guest suggestions, including matching without Spotify search", async () => {
  let perms = jellyfinOnly;
  const seen: unknown[] = [];
  const suggest = createGuestArtistSuggestions(async <T>(tool: string, args: Record<string, unknown>) => {
    seen.push([tool, args.provider, refusedLocally(tool, args, perms)]);
    return [] as T;
  }, () => [...GUEST_SEARCH_SOURCES, { id: "spotify" }], () => perms);
  const run = (query: string) => suggest(query, new AbortController().signal, () => {});
  const expected = (provider: string) => ["catalog_artist_suggestions", provider, false];
  await run("one");
  expect(seen.splice(0)).toEqual(["monochrome", "deezer", "youtube-music", "bandcamp", "musicbrainz"].map(expected));
  perms = { ...perms, searchOnline: false };
  await run("two");
  expect(seen).toEqual([]);
  expect(refusedLocally("catalog_artist_suggestions", { provider: "deezer" }, perms)).toBe(true);
  perms = { ...perms, spotify: "matching" };
  await run("three");
  expect(seen).toEqual([expected("spotify")]);
});

describe("guest library gate", () => {
  it("uses the lyrics permission for Wiktionary even for a word like spotify", () => {
    const args = { language: "en", word: "spotify" };
    expect(refusedLocally("lookup_word_online", args, jellyfinOnly)).toBe(false);
    expect(refusedLocally("lookup_word_online", args, { ...jellyfinOnly, searchOnline: false })).toBe(true);
  });
  it("never sends pasted lyrics to the host", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    http.setGuestPermissions(jellyfinOnly);
    await expect(http.call("select_current_track_lyric_candidate", {
      visibleTrack: { trackName:"Song", artistName:"Band", durationSeconds:180 },
      scopeId:"guest", candidateId:"paste", text:"Example"
    })).rejects.toThrow();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("refuses saved-library, playlist and collection reads the host did not share", () => {
    expect(refusedLocally("list_playlists", {}, jellyfinOnly)).toBe(true);
    expect(refusedLocally("list_collections", {}, jellyfinOnly)).toBe(true);
    // The library view holds whatever is shared, a media server included.
    expect(refusedLocally("list_tracks_page", { view: "library" }, jellyfinOnly)).toBe(false);
    const nothing = { ...jellyfinOnly, libraryAccess: { ...jellyfinOnly.libraryAccess, jellyfin: false } };
    expect(refusedLocally("list_tracks_page", { view: "library" }, nothing)).toBe(true);
    expect(refusedLocally("ui_list_tracks_page", { view: "collection", collectionId: "c1" }, jellyfinOnly)).toBe(true);
    expect(refusedLocally("browse_jellyfin", {}, jellyfinOnly)).toBe(false);
  });
  it("allows what is shared", () => {
    const shared = { ...jellyfinOnly, libraryAccess: { ...jellyfinOnly.libraryAccess, savedLibrary: true, playlists: { mode: "selected" as const, playlists: ["c1"] } } };
    expect(refusedLocally("list_tracks_page", { view: "library" }, shared)).toBe(false);
    expect(refusedLocally("list_tracks_page", { view: "collection", collectionId: "c1" }, shared)).toBe(false);
    expect(refusedLocally("list_tracks_page", { view: "collection", collectionId: "c2" }, shared)).toBe(true);
    expect(refusedLocally("list_playlists", {}, shared)).toBe(false);
  });
  it("sends nothing and shows no toast text for refused boot reads", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    http.setGuestPermissions(jellyfinOnly);
    for (const [tool, args] of [["list_playlists", {}], ["list_tracks_page", { view: "collection", collectionId: "c1", limit: 1, offset: 0 }]] as const) {
      const failure = (await http.callTool(tool, args as Record<string, unknown>).catch(error => error)) as Error;
      expect(isSilentRefusal(String(failure))).toBe(true);
      expect(failure.message).toBe(NOT_SHARED_BACKGROUND);
    }
    expect(fetchMock).not.toHaveBeenCalled();
  });
  it("opens pages that use the host's Spotify sign-in only when Spotify is shared", () => {
    expect(refusedLocally("get_remote_artist", { artistId: "a" }, jellyfinOnly)).toBe(true);
    expect(refusedLocally("get_remote_artist", { artistId: "a" }, { ...jellyfinOnly, spotify: "search" })).toBe(false);
  });
  it("classifies catalog requests by structured provider selections rather than titles", () => {
    const online = { ...jellyfinOnly, searchOnline: true, spotify: "off" as const };
    const spotify = { ...jellyfinOnly, searchOnline: false, spotify: "search" as const };
    const both = { ...online, spotify: "search" as const };
    const artist = { provider: "musicbrainz", id: "fixture" };
    const origin = { provider: "spotify", id: "fixture" };
    const release = { release: { provider: "discogs", id: "fixture" }, title: "Spotify Sessions" };
    for (const [name, args] of [
      ["get_artist_tracks", { artist, query: "Spotify Sessions" }],
      ["get_release_tracks", { release }],
      ["search_albums", { query: "Spotify Sessions" }],
    ] as const) {
      expect(refusedLocally(name, args, online)).toBe(false);
      expect(refusedLocally(name, args, spotify)).toBe(true);
    }
    expect(refusedLocally("get_artist_artwork", { artist: origin, name: "MusicBrainz" }, spotify)).toBe(false);
    expect(refusedLocally("get_artist_artwork", { artist, origin }, online)).toBe(true);
    expect(refusedLocally("get_artist_artwork", { artist, origin }, spotify)).toBe(true);
    expect(refusedLocally("get_artist_artwork", { artist, origin }, both)).toBe(false);
    expect(refusedLocally("get_artist_artwork", { artist, origin: { provider: "library" } }, both)).toBe(true);
    expect(refusedLocally("get_release_tracks", { release: { ...release, provider: "spotify" } }, both)).toBe(true);
    expect(refusedLocally("get_remote_track", { provider: "library" }, both)).toBe(true);
  });
  it("asks only for the Spotify reads and media servers the server would answer", () => {
    const at = (spotify: GuestSwitches["spotify"], tool: string) => refusedLocally(tool, { provider: "spotify" }, { ...jellyfinOnly, spotify });
    expect(["matching", "search", "playlists"].map(level => at(level as GuestSwitches["spotify"], "list_remote_playlists"))).toEqual([true, true, false]);
    expect(["matching", "search", "playlists"].map(level => at(level as GuestSwitches["spotify"], "get_remote_playlist"))).toEqual([true, false, false]);
    expect(["matching", "search", "playlists"].map(level => at(level as GuestSwitches["spotify"], "search_remote_playlists"))).toEqual([true, false, false]);
    expect(refusedLocally("browse_subsonic", {}, jellyfinOnly)).toBe(true);
    expect(refusedLocally("get_subsonic_track_artwork", {}, jellyfinOnly)).toBe(true);
    // A cover follows a song in a shared playlist or in saved music; browsing that server does not.
    const off = { ...jellyfinOnly.libraryAccess!, jellyfin: false };
    for (const access of [{ ...off, playlists: { mode: "selected" as const, playlists: ["c1"] } }, { ...off, savedLibrary: true }]) {
      const perms = { ...jellyfinOnly, libraryAccess: access };
      expect(refusedLocally("get_jellyfin_track_artwork", {}, perms)).toBe(false);
      expect(refusedLocally("browse_jellyfin", {}, perms)).toBe(true);
    }
  });

  it("asks for beats only with the host's Beats and visualizations switch", () => {
    expect(refusedLocally("get_stream_beats", {}, jellyfinOnly)).toBe(true);
    expect(refusedLocally("get_stream_beats", {}, { ...jellyfinOnly, beats: true })).toBe(false);
  });
  it("checks view, edit and removal separately, including revocation", () => {
    const list = {mode:"selected" as const, playlists:["p"]};
    const granted = {...jellyfinOnly, libraryAccess:{...jellyfinOnly.libraryAccess, playlists:list},editPlaylists:list, removeSongs:true};
    const args = {playlistId:"p", entries:[{trackId:"x",ordinal:0}]};
    expect(refusedLocally("remove_playlist_entries",args,granted)).toBe(false);
    for (const change of [{removeSongs:false},{editPlaylists:{...list,playlists:[]}},{libraryAccess:jellyfinOnly.libraryAccess}])
      expect(refusedLocally("remove_playlist_entries",args,{...granted,...change})).toBe(true);
  });
  it("loads tags and artwork for public and shared stations only", () => {
    const granted={...jellyfinOnly, searchOnline:false,radioStations:{mode:"selected" as const,stations:["main"]}};
    expect(refusedLocally("list_radio_stations",{},granted)).toBe(false);
    for (const tool of ["get_station_details","resolve_radio_station_artwork"]) {
      expect(refusedLocally(tool,{stationId:"rb:960e57c5-0601-11e8-ae97-52543be04c81"},jellyfinOnly)).toBe(false);
      expect(refusedLocally(tool,{stationId:"shared:main"},granted)).toBe(false);
      expect(refusedLocally(tool,{stationId:"shared:rock"},granted)).toBe(true);
      expect(refusedLocally(tool,{stationId:"shared:main"},jellyfinOnly)).toBe(true);
    }
  });
  it("searches the public station directory with Search online, and asks nothing of the host's radio", () => {
    expect(refusedLocally("search_radio_stations", { query: "jazz", country: null, tag: null, limit: 20 }, jellyfinOnly)).toBe(false);
    expect(refusedLocally("search_radio_stations", { query: "jazz" }, { ...jellyfinOnly, searchOnline: false })).toBe(true);
    for (const tool of ["list_radio_stations", "add_radio_station", "add_custom_radio_station", "edit_radio_station_url", "remove_radio_station", "rename_radio_station",
      "poll_radio_station", "identify_radio_station", "resolve_radio_station_artwork", "resolve_radio_station_artwork_large", "get_radio_playlist_option",
      "set_radio_playlist_option", "list_radio_playlist_targets", "get_radio_song_track", "search_playback_history", "record_playback"]) {
      expect(refusedLocally(tool, { stationId: "main" }, jellyfinOnly), tool).toBe(true);
    }
  });
  it("turns a server refusal into friendly text for a guest, never the raw message", async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response(JSON.stringify({ isError: true, structuredContent: { error: { code: "TOKEN_SCOPE_DENIED", message: "The host has not shared that library view with guests" } } }), { status: 403 }));
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    const action = (await http.callTool("save_library_tracks", {}).catch(error => error)) as Error;
    expect(action.message).toBe(NOT_SHARED_ACTION);
  });
  it("does not ask for the album or lyrics of a song without an artist, and says why", async () => {
    const fetchMock = vi.fn(async () => new Response(JSON.stringify({ structuredContent: { result: {} } })));
    const http = new HttpTransport({ fetch: fetchMock as never, guest: true });
    http.setGuestPermissions(jellyfinOnly);
    const message = async (command: string, args: Record<string, unknown>) => ((await http.call(command, args).catch(error => error)) as Error).message;
    expect(await message("resolve_track_album", { track: { id: "youtube:x", title: "T", artist: " " } })).toBe(NO_ARTIST_ALBUM);
    for (const command of ["get_current_track_lyrics", "search_current_track_lyric_candidates"]) {
      expect(await message(command, { visibleTrack: { trackName: "T", artistName: "", durationSeconds: 1 } })).toBe(NO_ARTIST_LYRICS);
    }
    expect(fetchMock).not.toHaveBeenCalled();
    // The host says the same.
    for (const text of [NO_ARTIST_ALBUM, NO_ARTIST_LYRICS]) expect(source("guest_access")).toContain(`"${text}"`);
    await http.call("resolve_track_album", { track: { id: "youtube:x", title: "T", artist: "A" } });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
  it("strips class prefixes from any shown error", () => {
    expect(cleanErrorText("WebCallError: Nope")).toBe("Nope");
    expect(cleanErrorText("Error: WebCallError: Nope")).toBe("Nope");
    expect(cleanErrorText("Could not play")).toBe("Could not play");
  });
});

const rust = import.meta.glob("../../crates/burrata-daemon/src/{remote,guest_access,party}.rs", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const source = (file: string) => rust[`../../crates/burrata-daemon/src/${file}.rs`]!;
const quoted = (text: string) => [...text.replace(/\/\/.*$/gm, "").matchAll(/"([A-Za-z0-9_-]+)"/g)].map((match) => match[1]!);
const list = (file: string, name: string) => quoted(new RegExp(`const ${name}: &\\[[^\\]]*\\] = &\\[([\\s\\S]*?)\\];`).exec(source(file))![1]!);

it("has the server's guest tool lists, so a new or changed list is caught", () => {
  const guest = source("guest_access");
  // GUEST_DOWNLOAD_QUEUE_READS names tools no guest gets.
  const names = [...guest.matchAll(/^(?:pub(?:\([^)]+\))? )?const (\w*(?:TOOLS|BASELINE)\w*): &\[&str\]/gm)].map((match) => match[1]!);
  expect(Object.keys(GUEST_TOOL_LISTS).sort()).toEqual(names.sort());
  for (const [name, tools] of Object.entries(GUEST_TOOL_LISTS)) expect([...tools], name).toEqual(list("guest_access", name));
  expect(GUEST_SEARCH_SOURCES.map(source => source.id).sort()).toEqual(list("party", "GUEST_SEARCH_SOURCES").sort());
  expect([...LIBRARY_READ_TOOLS]).toEqual(list("party", "LIBRARY_READ_TOOLS"));
  const named = /const NAMED_TRACK_TOOLS[^=]*= &\[([\s\S]*?)\];/.exec(guest)![1]!;
  expect(Object.entries(NAMED_TRACK_TOOLS).flat()).toEqual(quoted(named));
  // The arms of the explicit library rule.
  const gate = guest.slice(guest.indexOf("fn explicit_library_gate"), guest.indexOf("pub(crate) fn catalog_browse_provider"));
  const arms = [...gate.matchAll(/^ {8}("[a-z_]+"(?: \| "[a-z_]+")*) =>/gm)].flatMap((match) => quoted(match[1]!));
  expect([...SHARED_LIBRARY_TOOLS].sort()).toEqual(arms.sort());
});

it("never lets through a tool the server keeps private from guests", () => {
  const denied = list("remote", "GUEST_DENIED_READ");
  const { SEARCH_TOOLS, EXPORT_TOOLS, SERVER_DOWNLOAD_TOOLS, PLAYBACK_READ_TOOLS, ACCOUNT_PLAYLIST_TOOLS, QUEUE_TOOLS, FULL_PLAYBACK_TOOLS, ...rest } = GUEST_TOOL_LISTS;
  expect(Object.values(rest).flat().filter((tool) => denied.includes(tool))).toEqual([]);
});

it("refuses by default: what the page used to send on every load stays here", () => {
  for (const tool of ["get_notes", "count_assets", "get_playlist_hierarchy", "enrich_search_result", "match_artist_playback_sources", "find_album_sources", "set_album_source", "reject_ai_match", "a_tool_added_tomorrow"]) {
    expect(refusedLocally(tool, {}, jellyfinOnly), tool).toBe(true);
  }
  expect(refusedLocally("resolve_track_album", {}, jellyfinOnly)).toBe(true);
  expect(refusedLocally("resolve_track_album", { track: { id: "t" } }, jellyfinOnly)).toBe(false);
  // The save: create, then the one batch, without any edit grant.
  const saver = { ...jellyfinOnly, savePlaylistsOnServer: true };
  expect(refusedLocally("create_playlist", { name: "x" }, saver)).toBe(false);
  expect(refusedLocally("add_tracks_to_playlist", { playlistId: "h", trackIds: ["a"] }, saver)).toBe(false);
});

it("keeps the party adapter's page and library calls within the daemon lists", () => {
  const page = pageCapabilities("party", null);
  const calls = partyTools({ ...page, catalogPages: true, library: true, hostPlaylists: true, lyrics: true, sources: ["deezer"] });
  const allowed = ["PARTY_GUEST_TOOLS", "PARTY_PAGES", "PARTY_LIBRARY_TOOLS"].flatMap(name => list("party", name));
  expect(calls.sort()).toEqual(allowed.filter(name => !["get_playback_snapshot", "playback_state"].includes(name)).sort());
  expect(partyTools(page)).not.toContain("get_lyrics");
});
