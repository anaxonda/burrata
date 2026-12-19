import { expect, it } from "vitest";
import { downloadTitle } from "./download-display";
import type { DownloadJob } from "./types";

const job = (track: Record<string, unknown>, candidate: Record<string, unknown> = {}, extra: Record<string, unknown> = {}) =>
  ({ id: "j", track: { id: "t", provider: "library", providerId: "t", sourceUrl: "", artist: "", title: "", favorite: false, provenance: {}, ...track }, candidate: { id: "c", provider: "slskd", title: "", url: "", ...candidate }, ...extra }) as unknown as DownloadJob;

it("never returns a blank download title", () => {
  expect(downloadTitle(job({ title: " Night Drive " }))).toBe("Night Drive");
  expect(downloadTitle(job({ provenance: { requestedTitle: "Requested" } }))).toBe("Requested");
  expect(downloadTitle(job({}, { title: "Artist\\Album\\01 Song.flac" }))).toBe("01 Song.flac");
  expect(downloadTitle(job({}, {}, { outputPath: "/srv/music/A/02 Other.flac" }))).toBe("02 Other.flac");
  expect(downloadTitle(job({}, { url: "https://x.test/watch/abc?x=1" }))).toBe("abc");
  expect(downloadTitle(job({}))).toBe("Untitled recording");
});

it("names a blank track as artist – title from the request, or the host's title", () => {
  expect(downloadTitle(job({ artist: "Band", provenance: { requestedTitle: "Tune" } }))).toBe("Band \u2013 Tune");
  expect(downloadTitle(job({ provenance: { requestedArtist: "A", requestedTitle: "T" } }))).toBe("A \u2013 T");
  expect(downloadTitle(job({}, {}, { title: "From the host" }))).toBe("From the host");
});
