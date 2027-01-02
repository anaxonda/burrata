import { expect, it, vi } from "vitest";
import { searchArtistLinks } from "./search-artist-links";

const anchor = { provider: "musicbrainz" as const, id: "3905011f-ac59-4d50-9095-1545a9944de8" };
const candidate = { provider: "youtube-music" as const, id: "UC1W5uWrqB0AkQmiq5Lmc6FA" };
const profile = { artist: { artist: anchor, name: "Claudio Arrau" }, aliases: [], links: [], topTracks: [] };

function links(result: unknown, enabled = true) {
  const corroborate = vi.fn(async () => result);
  const calls = { overrides: vi.fn(), profile: vi.fn(async () => profile), releases: vi.fn(async () => ({ items: [] })), corroborate, enabled: () => enabled };
  return { lookup: searchArtistLinks(calls as never), calls };
}

it("is proof only for a link to that very artist", async () => {
  const signal = new AbortController().signal;
  expect(await links({ status: "linked", artist: candidate }).lookup.match(anchor, candidate, signal)).toBe(true);
  expect(await links({ status: "linked", artist: { ...candidate, id: "UCsomeoneElse" } }).lookup.match(anchor, candidate, signal)).toBe(false);
  expect(await links({ status: "possible", artist: candidate }).lookup.match(anchor, candidate, signal)).toBe(false);
});

it("asks nothing for a source that is switched off", async () => {
  const { lookup, calls } = links({ status: "linked", artist: candidate }, false);
  expect(await lookup.match(anchor, candidate, new AbortController().signal)).toBe(false);
  expect(calls.profile).not.toHaveBeenCalled();
});
