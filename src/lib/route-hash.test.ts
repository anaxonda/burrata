import { describe, expect, it } from "vitest";
import { encodeRouteHash, ownsHash, parseRouteHash } from "./route-hash";

describe("route hash codec", () => {
  it("round-trips the addressable pages", () => {
    const cases: [Parameters<typeof encodeRouteHash>[0], string][] = [
      [{ view: "artist", artistRef: { provider: "musicbrainz", id: "db76f244-049f" } }, "#/artist/musicbrainz/db76f244-049f"],
      [{ view: "artist", spotifyArtistId: "abc" }, "#/artist/spotify/abc"],
      [{ view: "artist", spotifyAlbumId: "alb" }, "#/album/spotify/alb"],
      [{ view: "collections", collectionId: "p 1" }, "#/playlist/p%201"],
      [{ view: "library", libraryTab: "albums" }, "#/library/albums"],
      [{ view: "library", libraryTab: "albums", entity: { kind: "album", id: "album:7/x" } }, "#/library/album/album%3A7%2Fx"],
      [{ view: "settings", settingsCategory: "playback", settingsHome: false }, "#/settings/playback"],
      [{ view: "search", query: "a b" }, "#/search/a%20b"],
      [{ view: "history" }, "#/history"],
      [{ view: "works", query: "private draft" }, "#/works"],
    ];
    for (const [source, hash] of cases) expect(encodeRouteHash(source)).toBe(hash);
    expect(parseRouteHash("#/artist/musicbrainz/db76f244-049f")).toEqual({ kind: "artist", provider: "musicbrainz", id: "db76f244-049f" });
    expect(parseRouteHash("#/library/album/album%3A7%2Fx")).toEqual({ kind: "libraryEntity", entity: "album", id: "album:7/x" });
    expect(parseRouteHash("#/playlist/p%201")).toEqual({ kind: "playlist", id: "p 1" });
    expect(parseRouteHash("#/settings/playback")).toEqual({ kind: "settings", category: "playback" });
    expect(parseRouteHash("#/search/a%20b")).toEqual({ kind: "search", query: "a b" });
    expect(parseRouteHash("#/radio")).toEqual({ kind: "radio" });
    expect(parseRouteHash("#/works")).toEqual({ kind: "works" });
  });

  it("sends unknown, malformed and incomplete addresses home", () => {
    for (const hash of ["", "#", "#/", "#/nope", "#/artist/onlyprovider", "#/library/bogus", "#/playlist/%E0%A4%A", "#/album/other/1"]) {
      expect(parseRouteHash(hash)).toEqual({ kind: "home" });
    }
    expect(parseRouteHash("#/settings/nonsense")).toEqual({ kind: "settings" });
  });

  it("pages without an address encode to the home address", () => {
    expect(encodeRouteHash({ view: "library", libraryTab: "subsonic" })).toBe("#/");
    expect(encodeRouteHash({ view: "artist" })).toBe("#/");
    expect(encodeRouteHash({ view: "source-browser" })).toBe("#/");
  });

  it("owns only the empty hash and #/ addresses, never guest, kiosk, party or pairing hashes", () => {
    for (const hash of ["", "#", "#/artist/a/b"]) expect(ownsHash(hash)).toBe(true);
    for (const hash of ["#guest", "#kiosk", "#party=ABCD", "#pair=123456", "#p/abc"]) expect(ownsHash(hash)).toBe(false);
  });
});
