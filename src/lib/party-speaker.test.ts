import { describe, expect, it, vi } from "vitest";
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
    expect(audio.currentTime).toBe(23);
    expect(audio.muted).toBe(false);
    expect(send).toHaveBeenCalledWith({ action: "report", revision: 5, entryId: "e", partyId: "p", position: 23 });
    player.destroy();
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
  it("ignores a late play promise after leaving", async () => {
    const { player, audio, send } = setup();
    audio.play.mockImplementationOnce(async () => player.destroy());
    await player.poll(true);
    expect(send.mock.calls.map(([c]) => c.action)).toEqual(["state"]);
    expect(audio.muted).toBe(true);
  });
});
