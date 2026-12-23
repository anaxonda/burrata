import { describe, expect, it } from "vitest";
import { isRawToolError, plainToolError, toolErrorSummary } from "./tool-errors";
import { cleanErrorText } from "./not-shared";

const expired = "ffmpeg exited with status exit status: 8: [https @ 0x7a1c2e00] HTTP error 403 Forbidden\nhttps://cf-media.example.invalid/x.mp3?Policy=secret: Server returned 403 Forbidden (access denied)";

describe("raw tool errors", () => {
  it("turns an expired stream address into the short message", () => {
    expect(plainToolError(expired)).toBe("The source refused the audio stream.");
    expect(cleanErrorText(`Error: ${expired}`)).toBe("The source refused the audio stream.");
    expect(toolErrorSummary(expired)).toBe("ffmpeg · HTTP 403");
  });
  it("never passes raw text or an address through", () => {
    for (const raw of [expired, "ffmpeg exited with status signal: 9 (SIGKILL):", "yt-dlp exited with code 1", "ERROR: [soundcloud] 123: Unable to download", "error sending request for url (https://a.invalid/?token=1)"]) {
      expect(isRawToolError(raw)).toBe(true);
      expect(plainToolError(raw)).not.toMatch(/ffmpeg|yt-dlp|https?:|token|ERROR/i);
    }
  });
  it("leaves Burrata's own messages alone", () => {
    for (const own of ["YouTube support may be out of date; update yt-dlp in Settings → Troubleshooting", "FFmpeg was not found. Choose it in Settings.", "No playable audio match was found.", "Buffering audio"]) {
      expect(plainToolError(own)).toBe(own);
      expect(toolErrorSummary(own)).toBe("");
    }
  });
});
