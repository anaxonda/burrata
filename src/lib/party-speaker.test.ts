import { describe, expect, it, vi } from "vitest";
import { HttpTransport } from "./http-transport";
import { PartySpeaker, type PartyRoles } from "./party-speaker";

function setup() {
  let state: PartyRoles = {
    revision: 4, partyId: "p", isHost: true, isSpeaker: false, speakerControl: "host",
    output: { target: "me", prepare: true, release: false, remote: false },
    playback: { nowPlaying: { entryId: "e", track: { id: "song", title: "Song", artist: "Artist" }, position: 23, addedBy: null } },
  };
  const events = new Map<string, () => void>();
  const audio = { addEventListener: (name: string, handler: () => void) => events.set(name, handler),
    load: vi.fn(), pause: vi.fn(), play: vi.fn(async () => { events.get("loadedmetadata")?.(); }), muted: false, currentTime: 0, removeAttribute: vi.fn() };
  const send = vi.fn(async ({ action }: Record<string, unknown>) => {
    if (action === "pause") state.playback!.nowPlaying!.paused = false;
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
  it("keeps the first occurrence silent until the report is acknowledged", async () => {
    const { player, audio, send } = setup();
    const respond = send.getMockImplementation()!;
    let release!: () => void;
    send.mockImplementation(async args => {
      const state = await respond(args);
      if (args.action !== "report") return state;
      await new Promise<void>(resolve => release = resolve);
      return { ...state, playback: undefined };
    });
    const starting = player.poll(true);
    await vi.waitFor(() => expect(release).toBeDefined());
    expect(audio.muted).toBe(true);
    release();
    await starting;
    expect(audio.muted).toBe(false);
    player.destroy();
  });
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
  it("asks for a new tap if the browser blocks a resume on the unlocked element", async () => {
    const { player, audio } = setup();
    await player.poll(true);
    expect(player.needsTap).toBe(false);
    Object.assign(audio, { paused: true });
    audio.play.mockRejectedValueOnce(new DOMException("Blocked", "NotAllowedError"));
    await player.poll();
    expect(player.needsTap).toBe(true);
    await player.playHere();
    expect(audio.play).toHaveBeenCalledTimes(3);
    expect(player.needsTap).toBe(false);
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
  audio.play.mockImplementation(async () => { Object.assign(audio, { paused: false }); });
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

it("releases a paused replacement at its own position even when the same song repeats", async () => {
  const { player, audio, send, state } = setup();
  await player.poll(true);
  audio.currentTime = 81;
  const next = { ...state, isSpeaker: true, output: { ...state.output, prepare: false, target: null },
    playback: { nowPlaying: { ...state.playback!.nowPlaying!, entryId: "repeat", paused: true, position: 12 } } };
  send.mockResolvedValue(next);
  await player.poll();
  next.output.release = true;
  await player.poll();
  expect(send).toHaveBeenLastCalledWith({ action: "released", partyId: "p", revision: 4, entryId: "repeat", position: 12 });
  player.destroy();
});

it("recovers an early Opus end on the same iPhone element without advancing the party", async () => {
  vi.stubGlobal("navigator", { userAgent: "iPhone Safari/1" });
  const { audio, send, state } = setup();
  state.isSpeaker = true;
  state.output = { prepare: false, remote: true, target: null, release: false };
  Object.assign(audio, { canPlayType: () => "probably" });
  const create = vi.fn(() => audio as unknown as HTMLAudioElement);
  const sign = vi.fn(async () => ({ url: "/signed", info: { mimeType: "audio/webm", duration: 100, transcoded: false } }));
  const player = new PartySpeaker(send, sign, vi.fn(), vi.fn(), create);
  try {
    await player.poll(true);
    expect(audio).toMatchObject({ src: "/signed?format=safari-opus" });
    Object.assign(audio, { ended: true });
    sign.mockImplementationOnce(async () => {
      Object.assign(audio, { ended: false });
      return { url: "/retry", info: { mimeType: "audio/mp4", duration: 100, transcoded: false } };
    });
    await player.poll();
    expect(audio).toMatchObject({ src: "/retry?format=safari", muted: false, currentTime: 23 });
    expect(create).toHaveBeenCalledOnce();
    expect(send.mock.calls.map(([c]) => c.action)).not.toContain("ended");
  } finally {
    player.destroy();
    vi.unstubAllGlobals();
  }
});

it("stops immediately on confirmed removal", async () => {
  const { player, send, audio } = setup();
  await player.poll(true);
  send.mockRejectedValueOnce(Object.assign(new Error(), { code: "NOT_FOUND" }));
  await player.poll();
  expect(audio.removeAttribute).toHaveBeenCalledWith("src");
  player.destroy();
});

it("unlocks one element in the click and keeps it through muted preparation and completion", async () => {
  const { player, send, state, audio } = setup();
  const create = vi.fn();
  vi.stubGlobal("Audio", class { constructor() { create(); return audio; } });
  state.isSpeaker = true;
  state.output = { prepare: false, remote: true, target: null, release: false };
  try {
    await player.poll();
    expect(create).not.toHaveBeenCalled();
    const tap = player.playHere();
    expect(audio.play).toHaveBeenCalledOnce();
    await tap;
    expect(create).toHaveBeenCalledOnce();
    expect(audio).toMatchObject({ loop: false, src: "/signed", muted: false });
    Object.assign(audio, { ended: true });
    await player.poll();
    expect(send).toHaveBeenLastCalledWith({ action: "ended", partyId: "p", entryId: "e", revision: 4 });
  } finally {
    player.destroy();
    vi.unstubAllGlobals();
  }
});

it("reports time from the start of the song after loading a non-ranged stream", async () => {
  const { audio, state, send } = setup();
  state.isSpeaker = true;
  state.output = { prepare: false, remote: true, target: null, release: false };
  const sign = async () => ({ url: "/signed?key=test", info: { mimeType: "audio/mpeg", duration: 100, transcoded: true } });
  const player = new PartySpeaker(send, sign, vi.fn(), vi.fn(), () => audio as unknown as HTMLAudioElement);
  try {
    await player.poll(true);
    expect(audio).toMatchObject({ src: "/signed?key=test&start=23.000", currentTime: 0 });
    audio.currentTime = 4;
    await player.poll();
    expect(send).toHaveBeenLastCalledWith({ action: "report", partyId: "p", entryId: "e", revision: 4, position: 27 });
  } finally {
    player.destroy();
  }
});

it.each([false, true])("rechecks the assignment after restarting a converted stream at the outgoing position (revoked: %s)", async revoked => {
  const { audio, send, state } = setup();
  const sign = vi.fn(async () => ({ url: "/audio", info: { mimeType: "audio/mpeg", duration: 100, transcoded: true } }));
  audio.play.mockImplementation(async () => {
    expect(audio.muted).toBe(true);
    state.playback!.nowPlaying!.position = 17;
    if (revoked && audio.play.mock.calls.length === 2) {
      send.mockResolvedValueOnce({ ...state, isSpeaker: false });
    }
  });
  const player = new PartySpeaker(send, sign, vi.fn(), vi.fn(), () => audio as unknown as HTMLAudioElement);
  try {
    await player.poll(true);
    expect(sign).toHaveBeenCalledOnce();
    expect(audio.play).toHaveBeenCalledTimes(2);
    expect(audio).toMatchObject({ src: "/audio?start=17.000", currentTime: 0, muted: revoked });
    if (revoked) {
      expect(send).toHaveBeenLastCalledWith({ action: "state" });
      expect(send.mock.calls.some(([request]) => request.action === "report")).toBe(false);
      return;
    }
    expect(send).toHaveBeenLastCalledWith(expect.objectContaining({ action: "report", position: 17 }));
  } finally { player.destroy(); }
});

it("resumes on the same element after a long remote pause and stops on connection loss", async () => {
  vi.useFakeTimers();
  const { player, audio, state, send, sign } = setup();
  try {
    state.isHost = false;
    state.isSpeaker = true;
    state.output = { target: null, remote: true, prepare: false, release: false };
    const item = state.playback!.nowPlaying!;
    audio.pause.mockImplementation(() => { Object.assign(audio, { paused: true }); });
    const play = audio.play.getMockImplementation()!;
    audio.play.mockImplementation(async () => { await play(); Object.assign(audio, { paused: false }); });
    await player.poll(true);
    expect(audio).toMatchObject({ paused: false, muted: false });
    item.paused = true;
    for (let i = 0; i < 5; i++) {
      await player.poll();
      await vi.advanceTimersByTimeAsync(3000);
    }
    expect(audio).toMatchObject({ paused: true });
    item.paused = false;
    send.mockResolvedValueOnce(state).mockRejectedValueOnce(new Error("report lost"));
    await player.poll();
    expect(audio).toMatchObject({ paused: false, muted: false, currentTime: 23 });
    expect(sign).toHaveBeenCalledOnce();
    send.mockRejectedValue(new Error("offline"));
    await player.poll();
    await vi.advanceTimersByTimeAsync(10001);
    expect(audio).toMatchObject({ paused: true });
    expect(audio.removeAttribute).toHaveBeenCalledWith("src");
  } finally { player.destroy(); vi.useRealTimers(); }
});
