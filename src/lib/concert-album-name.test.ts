import { expect, it } from "vitest";
import { shortConcertDate } from "./live-concert-date";
import { concertAlbumName } from "./track-display";

it("reads a concert song's album as the hall and the date of every list", () => {
  expect(concertAlbumName({ provenance: { concert: { date: "2024-01-12", venue: "Harbour Hall" } } })).toBe(`Harbour Hall, ${shortConcertDate("2024-01-12")}`);
  expect(concertAlbumName({ provenance: { concert: { date: "2024-01-12", venue: null } } })).toBe(shortConcertDate("2024-01-12"));
  expect(concertAlbumName({ provenance: {} })).toBeUndefined();
});
