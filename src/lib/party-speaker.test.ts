import { describe, expect, it, vi } from "vitest";
import { HttpTransport } from "./http-transport";
import { PartySpeaker, type PartyRoles } from "./party-speaker";

function setup() {
  let state: PartyRoles = {
    revision: 4, partyId: "p", isHost: true, isSpeaker: false, speakerControl: "host",
    output: { target: "me", prepare: true, release: false, remote: false },
    playback: { nowPlaying: { entryId: "e", track: { id: "song", title: "Song", artist: "Artist" }, position: 23, addedBy: null } },
  };
  const audio = { pause: vi.fn(), play: vi.fn().mockResolvedValue(undefined), muted: false, currentTime: 0, removeAttribute: vi.fn() };
  const send = vi.fn(async ({ action }: Record<string, unknown>) => {
    if (action === "ready") {
      expect(audio.muted).toBe(true);
      expect(audio.play).toHaveBeenCalledOnce();
      state = { ...state, isSpeaker: true, revision: 5, output: { target: null, prepare: false, release: false, remote: true } };
    }
    return state;
  });
  const sign = vi.fn(async () => ({ url: "/signed" }));
  const player = new PartySpeaker(send, sign, vi.fn(), vi.fn(), () => audio as unknown as HTMLAudioElement);
  return { player, audio, send, sign, state };
}

describe("browser speaker", () => {
  it("waits for a tap, plays muted, then accepts the new revision", async () => {
    const { player, audio, send, sign } = setup();
    await player.poll();
    expect(sign).not.toHaveBeenCalled();
    await player.poll(true);
    expect(sign).toHaveBeenCalledWith("song", { probe: true, preload: true });
    expect(audio.currentTime).toBe(23);
    expect(audio.muted).toBe(false);
    expect(send).toHaveBeenCalledWith({ action: "report", revision: 5, entryId: "e", partyId: "p", position: 23 });
    player.destroy();
  });
  it("asks once through stream signing on play and keeps the unverified mark across polls", async () => {
    const { audio, send, state } = setup();
    state.isSpeaker = true;
    state.output = { target: null, remote: true, prepare: false, release: false };
    const item = state.playback!.nowPlaying!;
    item.paused = true;
    audio.pause.mockImplementation(() => { Object.assign(audio, { paused: true }); });
    audio.play.mockImplementation(async () => { Object.assign(audio, { paused: false }); });
    const match = vi.fn(() => ({ sourceMetadata: { aiMatched: true } }));
    const http = new HttpTransport({ guest: true, fetch: async (url, init) => {
      expect(url).toBe("/v1/stream/sign");
      const body = JSON.parse(String(init?.body));
      const eligible = body.trackId === "song" && body.probe && !body.preload;
      return Response.json(eligible
        ? { url: "/matched", info: { unverified: match() } }
        : { probeError: { status: 404 } });
    } });
    const changed = vi.fn(), failed = vi.fn();
    const player = new PartySpeaker(send, http.signStream.bind(http), changed, failed, () => audio as unknown as HTMLAudioElement);
    await player.poll(true);
    item.paused = false;
    await player.poll();
    expect(failed).not.toHaveBeenCalled();
    expect(match).toHaveBeenCalledOnce();
    expect(audio).toMatchObject({ src: "/matched", muted: false });
    expect(audio.play).toHaveBeenCalledOnce();
    expect(changed).toHaveBeenLastCalledWith(state, true);
    player.destroy();
  });
  it("keeps the muted element when the next song takes longer than the old watchdog", async () => {
    vi.useFakeTimers();
    const { player, audio, send, state, sign } = setup();
    try {
      await player.poll(true);
      send.mockResolvedValue({
        ...state, isSpeaker: true,
        output: { target: null, remote: true, prepare: false, release: false },
        playback: { nowPlaying: { ...state.playback!.nowPlaying!, entryId: "next" } },
      });
      sign.mockImplementationOnce(async () => {
        await vi.advanceTimersByTimeAsync(11000);
        return { url: "/next" };
      });
      await player.poll();
      expect(audio).toMatchObject({ src: "/next", muted: false });
      expect(audio.removeAttribute).not.toHaveBeenCalled();
    } finally {
      player.destroy();
      vi.useRealTimers();
    }
  });
  it("declines an invitation without signing or playing", async () => {
    const { player, audio, send, sign, state } = setup();
    await player.decline(state);
    expect(send).toHaveBeenCalledWith({ action: "cancel", revision: 4, partyId: "p" });
    expect(sign).not.toHaveBeenCalled();
    expect(audio.play).not.toHaveBeenCalled();
    player.destroy();
  });
  it.each(["refusal", "stream failure"])("cancels on %s before releasing the old speaker", async (kind) => {
    const { player, audio, send, sign } = setup();
    if (kind === "refusal") audio.play.mockRejectedValueOnce(new Error());
    else sign.mockRejectedValueOnce(new Error());
    await player.poll(true);
    expect(send.mock.calls.map(([c]) => c.action)).toEqual(["state", "cancel"]);
    expect(audio.muted).toBe(true);
    player.destroy();
  });
  it("adds a song even while a poll is on its way, and hands the refusal to the caller", async () => {
    const { player, send, state } = setup();
    let answer = (_: PartyRoles) => {};
    send.mockImplementationOnce(() => new Promise<PartyRoles>((done) => { answer = done; }));
    const poll = player.poll();
    await player.add("mine");
    expect(send).toHaveBeenLastCalledWith({ action: "add", partyId: "p", revision: 4, trackId: "mine" });
    answer(state);
    await poll;
    send.mockResolvedValueOnce(state).mockRejectedValueOnce(Object.assign(new Error("changed"), { code: "BUSY" }));
    await player.add("mine");
    send.mockResolvedValueOnce(state).mockRejectedValueOnce(Object.assign(new Error("no"), { code: "NOT_FOUND" }));
    await expect(player.add("private")).rejects.toThrow("no");
    player.destroy();
  });
  it("tells a lost connection from a party this browser is no longer in", async () => {
    const failed = vi.fn(), send = vi.fn();
    const player = new PartySpeaker(send, vi.fn(), vi.fn(), failed);
    send.mockRejectedValueOnce(Object.assign(new Error(), { code: "UNREACHABLE" }));
    await player.poll();
    send.mockRejectedValueOnce(Object.assign(new Error(), { code: "NOT_FOUND" }));
    await player.poll();
    expect(failed.mock.calls).toEqual([[false], [true]]);
    player.destroy();
  });
  it("ignores a late play promise after leaving", async () => {
    const { player, audio, send } = setup();
    audio.play.mockImplementationOnce(async () => player.destroy());
    await player.poll(true);
    expect(send.mock.calls.map(([c]) => c.action)).toEqual(["state"]);
    expect(audio.muted).toBe(true);
  });
});

it.each([true, false])("after a lost release response, plays only if the server still assigns this session (%s)", async (retained) => {
  const { player, audio, send, state } = setup();
  await player.poll(true);
  const resumed = { ...state, isSpeaker: retained, revision: 7, output: { target: null, remote: retained, prepare: false, release: false } };
  audio.pause.mockImplementation(() => Object.assign(audio, { paused: true }));
  audio.play.mockImplementation(async () => Object.assign(audio, { paused: false }));
  send.mockResolvedValueOnce({ ...resumed, isSpeaker: true, revision: 6, output: { target: "server", remote: true, prepare: false, release: true } })
    .mockRejectedValueOnce(new Error("response lost")).mockResolvedValue(resumed);
  audio.currentTime = 29;
  await player.poll();
  expect(send).toHaveBeenCalledWith({ partyId: "p", revision: 6, action: "released", entryId: "e", position: 29 });
  expect(audio.play).toHaveBeenCalledTimes(1);
  await player.poll();
  expect(audio.play).toHaveBeenCalledTimes(retained ? 2 : 1);
  player.destroy();
});
