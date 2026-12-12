import { describe, expect, it } from "vitest";
import { failureNeedsYtDlpUpdate, plainSkipMessage, playAnywayDescription, playAnywayOffer, failureOffersAnotherSource, YOUTUBE_SUPPORT_OUTDATED } from "./playback-notices";

describe("choose another source", () => {
  it("offers source choice after transport and recording verification failures", () => {
    expect(failureOffersAnotherSource("Playback startup timed out")).toBe(true);
    expect(failureOffersAnotherSource("YouTube refused the audio stream (HTTP 403)")).toBe(true);
    expect(failureOffersAnotherSource("No matching audio source was found")).toBe(false);
    expect(failureOffersAnotherSource("Only matching result was a preview. Choose a full recording.")).toBe(true);
    expect(failureOffersAnotherSource("YouTube recording unconfirmed. Missing fresh verified artist channel. SoundCloud audio is DRM protected.")).toBe(true);
    expect(failureOffersAnotherSource("Audio stream tail check timed out")).toBe(true);
    expect(failureOffersAnotherSource("")).toBe(false);
    expect(failureOffersAnotherSource(null)).toBe(false);
  });
});

describe("playback notices", () => {
  it("recognizes only the exact yt-dlp outdated reason", () => {
    expect(failureNeedsYtDlpUpdate(YOUTUBE_SUPPORT_OUTDATED)).toBe(true);
    expect(failureNeedsYtDlpUpdate(`${YOUTUBE_SUPPORT_OUTDATED} `)).toBe(true);
    expect(failureNeedsYtDlpUpdate("YouTube support may be out of date")).toBe(false);
    expect(failureNeedsYtDlpUpdate(null)).toBe(false);
  });
  it("prefers the structured needsYtDlpUpdate flag over message matching", () => {
    expect(failureNeedsYtDlpUpdate({ reason: "Audio source access was denied", needsYtDlpUpdate: true })).toBe(true);
    expect(failureNeedsYtDlpUpdate({ reason: YOUTUBE_SUPPORT_OUTDATED, needsYtDlpUpdate: false })).toBe(false);
    expect(failureNeedsYtDlpUpdate({ reason: YOUTUBE_SUPPORT_OUTDATED })).toBe(true);
    expect(failureNeedsYtDlpUpdate({ reason: "other" })).toBe(false);
  });
  it("writes a plain skip message with a shortened artist", () => {
    expect(plainSkipMessage("Song", "A", "No playable audio match")).toBe("Couldn't play Song by A: No playable audio match.");
    expect(plainSkipMessage("Song", "A, B, C & D", "Gone.")).toBe("Couldn't play Song by A, B +2 more: Gone.");
    expect(plainSkipMessage("Song", null, "Gone")).toBe("Couldn't play Song: Gone.");
  });
  it("accepts only an exact offered YouTube source for the failed track", () => {
    const offer = { provider: "youtube", candidateId: "youtube:ELgXv4InYgE", url: "https://www.youtube.com/watch?v=ELgXv4InYgE",
      title: "Clair de lune (Official Audio)", uploader: "Erich Kunzel", durationSeconds: 332, reasons: ["titleAgrees"] };
    const failure = { trackId: "musicbrainz:x", title: "Clair de lune", artist: "Erich Kunzel", reason: "No match", playAnyway: offer };
    expect(playAnywayOffer(failure)).toEqual(offer);
    expect(playAnywayDescription(offer)).toBe("Play this unverified source and remember it for this recording: Clair de lune (Official Audio) by Erich Kunzel (5:32)");
    expect(playAnywayOffer({ ...failure, playAnyway: null })).toBeNull();
    expect(playAnywayOffer({ ...failure, trackId: null })).toBeNull();
    expect(playAnywayOffer({ ...failure, playAnyway: { ...offer, url: "https://evil.example/watch?v=ELgXv4InYgE" } })).toBeNull();
    expect(playAnywayOffer({ ...failure, playAnyway: { ...offer, provider: "soundcloud" } })).toBeNull();
    expect(playAnywayOffer({ ...failure, playAnyway: { ...offer, candidateId: "youtube:bad" } })).toBeNull();
  });
});
