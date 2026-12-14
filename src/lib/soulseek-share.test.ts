// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";

const callMock = vi.hoisted(() => vi.fn());
vi.mock("./api", () => ({ call: callMock }));
import { sharable, soulseekShare } from "./soulseek-share.svelte";

const track = (id: string) => ({ id });
beforeEach(() => { callMock.mockReset(); });

describe("Share on Soulseek per track", () => {
  it("is offered only when Soulseek is set up and sharing is chosen or off", async () => {
    callMock.mockResolvedValue({ mode: "chosen", chosen: ["a"], enabled: true });
    await soulseekShare.load();
    expect(soulseekShare.available).toBe(true);
    callMock.mockResolvedValue({ mode: "library", chosen: [], enabled: true });
    await soulseekShare.load();
    expect(soulseekShare.available).toBe(false);
    callMock.mockResolvedValue({ mode: "off", chosen: [], enabled: false });
    await soulseekShare.load();
    expect(soulseekShare.available).toBe(false);
  });

  it("is not offered when the tool is refused", async () => {
    callMock.mockImplementation(() => Promise.reject(new Error("not allowed")));
    await soulseekShare.load();
    expect(soulseekShare.available).toBe(false);
  });

  it("adds and removes single tracks, and switches off to chosen with the first share", async () => {
    callMock.mockResolvedValue({ mode: "off", chosen: [], enabled: true });
    await soulseekShare.load();
    expect(soulseekShare.label([track("a")])).toBe("Share on Soulseek…");
    callMock.mockResolvedValue({ mode: "chosen", chosen: ["a"], enabled: true });
    await soulseekShare.run([track("a")]);
    expect(callMock).toHaveBeenLastCalledWith("set_soulseek_share", { mode: "chosen", addTrackIds: ["a"] });
    expect(soulseekShare.isShared(track("a"))).toBe(true);
    expect(soulseekShare.label([track("a")])).toBe("Stop sharing on Soulseek");
    expect(soulseekShare.label([track("a"), track("b")])).toBe("Share on Soulseek");
    await soulseekShare.run([track("b")]);
    expect(callMock).toHaveBeenLastCalledWith("set_soulseek_share", { addTrackIds: ["b"] });
    callMock.mockResolvedValue({ mode: "chosen", chosen: [], enabled: true });
    soulseekShare.chosen = new Set(["a"]);
    await soulseekShare.run([track("a")]);
    expect(callMock).toHaveBeenLastCalledWith("set_soulseek_share", { removeTrackIds: ["a"] });
  });

  it("only tracks with a library file can be shared", () => {
    expect(sharable({ localAvailability: "available" })).toBe(true);
    expect(sharable({ localPath: "/music/x.flac" })).toBe(true);
    expect(sharable({ localAvailability: "missing", localPath: "/music/x.flac" })).toBe(false);
    expect(sharable({})).toBe(false);
  });
});
