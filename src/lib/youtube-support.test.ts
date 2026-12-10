import { describe, expect, it, vi } from "vitest";
import { lastCheckSummary, updateYoutubeSupport, youtubeOutcomeMessage, youtubeProgressLabel, youtubeSupportNeedsAttention, type YoutubeUpdateProgress } from "./youtube-support";

function deps(handlers: Record<string, (args?: Record<string, unknown>) => unknown>, progress: YoutubeUpdateProgress[] = []) {
  const calls: string[] = [];
  const unlisten = vi.fn();
  return {
    calls, unlisten, progress,
    value: {
      call: (async (command: string, args?: Record<string, unknown>) => {
        calls.push(command);
        const handler = handlers[command];
        if (!handler) throw new Error(`Unexpected ${command}`);
        return handler(args);
      }) as never,
      listen: (async (_event: string, handler: (event: { payload: { operationId: string; progress: YoutubeUpdateProgress } }) => void) => {
        handler({ payload: { operationId: "other", progress: { stage: "verifying" } } });
        handler({ payload: { operationId: "op", progress: { stage: "downloading", receivedBytes: 5, totalBytes: 10 } } });
        return unlisten;
      }) as never,
      onProgress: (next: YoutubeUpdateProgress) => progress.push(next),
      newOperationId: () => "op",
    },
  };
}

describe("youtube support update flow", () => {
  it("checks, installs the stable update with this operation's progress, and stops listening", async () => {
    const fake = deps({
      youtube_support_check: () => ({ available: true, version: "2026.12.01" }),
      youtube_support_update: (args) => { expect(args).toEqual({ channel: "stable", operationId: "op" }); return { activeVersion: "2026.12.01" }; },
    });
    expect(await updateYoutubeSupport(fake.value)).toEqual({ kind: "updated", version: "2026.12.01" });
    expect(fake.calls).toEqual(["youtube_support_check", "youtube_support_update"]);
    expect(fake.progress).toHaveLength(2);
    expect(fake.progress).toContainEqual({ stage: "downloading", receivedBytes: 5, totalBytes: 10 });
    expect(fake.progress).not.toContainEqual({ stage: "verifying" });
    expect(fake.unlisten).toHaveBeenCalledOnce();
  });
  it("does not install when already current", async () => {
    const fake = deps({
      youtube_support_check: () => ({ available: false, version: "2026.11.23" }),
      youtube_support_status: () => ({ activeVersion: "2026.11.23" }),
    });
    expect(await updateYoutubeSupport(fake.value)).toEqual({ kind: "current", version: "2026.11.23" });
    expect(fake.calls).not.toContain("youtube_support_update");
  });
  it("distinguishes a user-managed yt-dlp from a failed install", async () => {
    const external = deps({ youtube_support_check: () => { throw new Error("Burrata uses an externally managed yt-dlp executable"); } });
    expect(await updateYoutubeSupport(external.value)).toEqual({ kind: "external" });
    const failed = deps({ youtube_support_check: () => { throw "offline"; } });
    const outcome = await updateYoutubeSupport(failed.value);
    expect(outcome).toEqual({ kind: "failed", message: "offline" });
    expect(youtubeOutcomeMessage(outcome)).toBe("Could not update YouTube support: offline");
    expect(failed.unlisten).toHaveBeenCalledOnce();
  });
});

describe("youtube support presentation", () => {
  it("badges only when an update is available or the extractor looks outdated", () => {
    expect(youtubeSupportNeedsAttention(null)).toBe(false);
    expect(youtubeSupportNeedsAttention({ activeVersion: "1", updateAvailable: false })).toBe(false);
    expect(youtubeSupportNeedsAttention({ activeVersion: "1", updateAvailable: null })).toBe(false);
    expect(youtubeSupportNeedsAttention({ activeVersion: "1", updateAvailable: true })).toBe(true);
    expect(youtubeSupportNeedsAttention({ activeVersion: "1", updateAvailable: false, suspectOutdated: true })).toBe(true);
  });
  it("summarises the last check", () => {
    const now = 10 * 3_600_000;
    expect(lastCheckSummary(null, now)).toContain("Not checked yet");
    expect(lastCheckSummary({ activeVersion: "1", lastCheckedAtMs: now - 3 * 3_600_000, updateAvailable: false, lastCheckMessage: "yt-dlp is up to date." }, now)).toBe("Last checked 3 hours ago: yt-dlp is up to date.");
    expect(lastCheckSummary({ activeVersion: "1", lastCheckedAtMs: now - 60_000, updateAvailable: true, latestVersion: "2026.12.01" }, now)).toBe("Last checked 1 minute ago: yt-dlp 2026.12.01 is available.");
    expect(lastCheckSummary({ activeVersion: "1", lastCheckedAtMs: now, updateAvailable: null, lastCheckMessage: "Could not check for updates: offline" }, now)).toBe("Last checked just now: Could not check for updates: offline");
  });
  it("labels progress", () => {
    expect(youtubeProgressLabel(null)).toContain("Updating");
    expect(youtubeProgressLabel({ stage: "downloading", receivedBytes: 5, totalBytes: 10 })).toBe("Downloading YouTube support… 50%");
    expect(youtubeProgressLabel({ stage: "downloading", receivedBytes: 2 * 1048576, totalBytes: null })).toBe("Downloading YouTube support… 2.0 MiB");
  });
});
