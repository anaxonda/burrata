import { describe, expect, it, vi } from "vitest";
import { guestBatchDownload } from "./guest-album-download";

describe("a guest's album or selection download", () => {
  const run = async (count: number, allowed: boolean) => {
    const download = vi.fn(), notice = vi.fn();
    const tracks = Array.from({ length: count }, (_, i) => ({ id: `t${i}` }));
    const receipt = await guestBatchDownload(tracks, allowed, download, notice);
    return { download, notice, receipt };
  };
  it("downloads a single track to the device", async () => {
    const { download, notice } = await run(1, true);
    expect(download).toHaveBeenCalledWith("t0");
    expect(notice).not.toHaveBeenCalled();
  });
  it("explains how to download several, and a refusal", async () => {
    expect((await run(3, true)).notice.mock.calls[0][0]).toContain("one at a time");
    const refused = await run(3, false);
    expect(refused.notice.mock.calls[0][0]).toContain("not allowed");
    expect(refused.download).not.toHaveBeenCalled();
    expect(refused.receipt.status).toBe("cancelled");
  });
});
