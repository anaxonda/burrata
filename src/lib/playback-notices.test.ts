import { describe, expect, it } from "vitest";
import { failureNeedsYtDlpUpdate, plainSkipMessage, YOUTUBE_SUPPORT_OUTDATED } from "./playback-notices";

describe("playback notices", () => {
  it("recognizes only the exact yt-dlp outdated reason", () => {
    expect(failureNeedsYtDlpUpdate(YOUTUBE_SUPPORT_OUTDATED)).toBe(true);
    expect(failureNeedsYtDlpUpdate(`${YOUTUBE_SUPPORT_OUTDATED} `)).toBe(true);
    expect(failureNeedsYtDlpUpdate("YouTube support may be out of date")).toBe(false);
    expect(failureNeedsYtDlpUpdate(null)).toBe(false);
  });
  it("writes a plain skip message with a shortened artist", () => {
    expect(plainSkipMessage("Song", "A", "No playable audio match")).toBe("Couldn't play Song by A: No playable audio match.");
    expect(plainSkipMessage("Song", "A, B, C & D", "Gone.")).toBe("Couldn't play Song by A, B +2 more: Gone.");
    expect(plainSkipMessage("Song", null, "Gone")).toBe("Couldn't play Song: Gone.");
  });
});
