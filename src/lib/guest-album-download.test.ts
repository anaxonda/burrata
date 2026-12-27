import { describe, expect, it, vi } from "vitest";
import { guestBatchDownload } from "./guest-album-download";

describe("a guest's album or selection download", () => {
  const run = async (count: number, allowed: boolean, zips = true) => {
    const download = vi.fn(), zip = vi.fn(), notice = vi.fn();
    const tracks = Array.from({ length: count }, (_, i) => ({ id: `t${i}` }));
    const receipt = await guestBatchDownload(tracks, allowed, download, zips ? zip : undefined, notice);
    return { download, zip, notice, receipt, tracks };
  };
  it("downloads a single track to the device", async () => {
    const { download, zip, notice } = await run(1, true);
    expect(download).toHaveBeenCalledWith("t0");
    expect(zip).not.toHaveBeenCalled();
    expect(notice).not.toHaveBeenCalled();
  });
  it("downloads several as one zip file", async () => {
    const { download, zip, notice, tracks } = await run(3, true);
    expect(zip).toHaveBeenCalledWith(tracks);
    expect(download).not.toHaveBeenCalled();
    expect(notice).not.toHaveBeenCalled();
  });
  it("explains a refusal, and an app without zip files", async () => {
    const refused = await run(3, false);
    expect(refused.notice.mock.calls[0][0]).toContain("not allowed");
    expect(refused.zip).not.toHaveBeenCalled();
    expect(refused.receipt.status).toBe("cancelled");
    expect((await run(3, true, false)).notice).toHaveBeenCalledOnce();
  });
});
