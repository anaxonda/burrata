import { describe, expect, it } from "vitest";
import { artistCatalogUrl, linkedCatalogArtist, nativeBandcampArtist, spotifyArtistReleaseCredits, visibleArtistCrosswalk } from "./artist-catalog";

describe("native Bandcamp artist routes", () => {
  const artist = { provider: "bandcamp" as const, id: "https://fixture.bandcamp.com" };

  it("canonicalizes a native music URL from an explicit profile relation", () => {
    expect(linkedCatalogArtist({ label: "Bandcamp", url: "https://Fixture.bandcamp.com/music/?campaign=1#artist" })).toEqual(artist);
    expect(artistCatalogUrl(artist)).toBe(artist.id);
  });

  it.each([
    "https://bandcamp.com/fan",
    "https://daily.bandcamp.com/music",
    "https://fixture.bandcamp.com/album/music",
    "https://fixture.bandcamp.com:444/music",
    "https://login@fixture.bandcamp.com/music",
    "https://fixture.bandcamp.com.example.org/music",
    "https://music.example.org/music",
  ])("leaves unsupported relation %s external", url => {
    expect(nativeBandcampArtist(url)).toBeNull();
    expect(linkedCatalogArtist({ label: "Bandcamp", url })).toBeNull();
  });
});

describe("Spotify artist release credits", () => {
  const artist = { provider: "spotify" as const, id: "0123456789012345678901" };
  const sourceUrl = "https://open.spotify.com/album/0123456789012345678902";

  it("preserves album-level artist credits when Spotify supplies them", () => {
    expect(spotifyArtistReleaseCredits(artist, "Hermanos Gutiérrez", ["Hermanos Gutiérrez", "Guest"], sourceUrl))
      .toEqual([
        { name: "Hermanos Gutiérrez", role: "artist", sourceUrl },
        { name: "Guest", role: "artist", sourceUrl },
      ]);
  });

  it("uses the verified Spotify artist page only as a candidate hint when album credits are absent", () => {
    expect(spotifyArtistReleaseCredits(artist, " Hermanos Gutiérrez ", [], sourceUrl))
      .toEqual([{ name: "Hermanos Gutiérrez", artist, role: "artist", creditedAs: "Hermanos Gutiérrez", joinPhrase: "", sourceUrl }]);
    expect(spotifyArtistReleaseCredits(artist, " ", [], sourceUrl)).toEqual([]);
  });
});

describe("guest artist crosswalk", () => {
  it("uses only granted links and leaves conflicting provider IDs unmerged", () => {
    const discogs = { provider: "discogs", id: "731" } as const;
    const spotify = { provider: "spotify", id: "0123456789012345678912" } as const;
    const musicbrainz = { provider: "musicbrainz", id: "b10c81f8-2827-4f00-bc21-6a92f618358a" } as const;
    expect(visibleArtistCrosswalk([discogs, spotify, musicbrainz], ["musicbrainz", "discogs"])).toEqual([discogs, musicbrainz]);
    expect(visibleArtistCrosswalk([discogs, spotify, musicbrainz], ["spotify"])).toEqual([spotify]);
    expect(visibleArtistCrosswalk([discogs, { ...discogs, id: "888" }, spotify], ["discogs", "spotify"])).toEqual([spotify]);
    expect(visibleArtistCrosswalk([discogs, discogs], ["discogs"])).toEqual([discogs]);
  });
});
