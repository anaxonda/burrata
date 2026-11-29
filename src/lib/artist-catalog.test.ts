import { describe, expect, it } from "vitest";
import { spotifyArtistReleaseCredits } from "./artist-catalog";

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
