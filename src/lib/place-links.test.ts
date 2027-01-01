import { expect, it } from "vitest";
import type { ArtistProfile, ArtistSearchResult } from "./artist-types";
import { artistPlaceLinks, stationPlaceLink } from "./place-links";

const artist: ArtistSearchResult = {
  artist: { provider: "musicbrainz", id: "00000000-0000-4000-8000-000000000001" },
  name: "Fixture Artist", sourceUrl: "https://musicbrainz.org/artist/00000000-0000-4000-8000-000000000001",
  artistType: "Person", country: "CA",
};
const beginArea = { mbid: "00000000-0000-4000-8000-000000000002", name: "Toronto", type: "City" };
const associatedArea = { mbid: "00000000-0000-4000-8000-000000000003", name: "Canada", type: "Country", countryCode: "CA" };
const profile = { artist, beginArea, associatedArea } as ArtistProfile;

it("uses the exact MusicBrainz profile identity for distinct origin and association links", () => {
  expect(artistPlaceLinks(artist, profile)).toEqual([
    { label: "Born in", name: "Toronto", entry: { area: beginArea } },
    { label: "Main association", name: "Canada", entry: { area: associatedArea } },
  ]);
  expect(artistPlaceLinks(artist, { ...profile, beginArea: { ...beginArea, mbid: "bad-id" } })).toHaveLength(1);
  expect(artistPlaceLinks({ ...artist, artist: { provider: "discogs", id: "123" } }, profile)).toEqual([]);
  expect(artistPlaceLinks(artist, { ...profile, artist: { ...artist, artist: { ...artist.artist, id: "other" } } }))
    .toEqual([{ label: "Reported location", name: "Canada", entry: { draft: "CA" } }]);
  expect(artistPlaceLinks({ ...artist, country: "Worldwide" })).toEqual([]);
});

it("prefills only the plain location of a Radio Browser directory station", () => {
  const station = { id: "rb:fixture", provider: "radio_browser", country: "Canada", location: { countryCode: "CA", region: "Ontario" } };
  expect(stationPlaceLink(station)?.entry).toEqual({ draft: "Ontario" });
  expect(stationPlaceLink({ ...station, location: { countryCode: "CA" } })?.entry).toEqual({ draft: "CA" });
  expect(stationPlaceLink({ ...station, id: "shared:fixture" })).toBeUndefined();
  expect(stationPlaceLink({ ...station, isCustom: true })).toBeUndefined();
  expect(stationPlaceLink({ ...station, country: "Unknown", location: { region: "https://example.test" } })).toBeUndefined();
});
