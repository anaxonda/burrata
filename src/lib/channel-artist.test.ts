import { expect, it } from "vitest";
import { artistIsOnlyChannel } from "./channel-artist";
import type { Track } from "./types";

function row(artist: string, provenance: unknown, title = "Winter Song Some Singer and Another Singer", provider = "youtube"): Track {
  return { id: `${provider}:abcdefghijk`, provider, providerId: "abcdefghijk", sourceUrl: "", title, artist, favorite: false, provenance };
}

it("knows an uploader from what the playlist or the video recorded", () => {
  expect(artistIsOnlyChannel(row("uploader1969", { sourceKind: "youtubePublicPlaylist", artistSource: "uploader", channelName: "uploader1969" }))).toBe(true);
  // Saved before the source said so; playing the video recorded its channel.
  expect(artistIsOnlyChannel(row("uploader1969", { sourceKind: "youtubePublicPlaylist", channelName: "uploader1969" }))).toBe(true);
  expect(artistIsOnlyChannel(row("Concert Uploads", { rawCaptures: [{ metadata: { channelName: "Concert Uploads" } }] }))).toBe(true);
});

it("does not guess for an old row that recorded no channel", () => {
  expect(artistIsOnlyChannel(row("Some Singer", { sourceKind: "youtubePublicPlaylist" }))).toBe(false);
  expect(artistIsOnlyChannel(row("", { channelName: "uploader1969" }))).toBe(false);
});

it.each([
  ["a Topic channel", row("Some Singer", { channelName: "Some Singer - Topic" }, "Winter Song")],
  ["a VEVO channel", row("SomeSingerVEVO", { channelName: "SomeSingerVEVO" }, "Winter Song")],
  ["the caption's own artist", row("Some Singer", { channelName: "Some Singer" }, "Some Singer - Winter Song (Official Video)")],
  ["an edited artist", row("Some Singer", { artistSource: "uploader", channelName: "Some Singer", manualFields: { artist: true } })],
  ["an artist corrected later", row("Some Singer", { artistSource: "uploader", channelName: "uploader1969" })],
  ["a channel confirmed by a catalog match", row("Some Singer", { artistSource: "uploader", channelName: "Some Singer", fieldSources: { album: { provider: "musicbrainz", evidence: ["title", "runtime", "saved-artist"] } } })],
  ["artist metadata of the recording", row("Some Singer", { artistSource: "metadata", uploader: "Some Singer" })],
  ["another provider", row("Some Singer", { channelName: "Some Singer" }, "Winter Song", "soundcloud")],
])("keeps %s", (_name, track) => { expect(artistIsOnlyChannel(track)).toBe(false); });
