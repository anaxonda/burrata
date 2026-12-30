// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { PartyPlayer } from "./party-player";
import type { PartyGuestState } from "./party";
import { allowedFrom } from "./my-permissions";
import type { Track } from "./types";

function fixture() {
  const item = { entryId: "a", track: { id: "same", title: "Song" }, addedBy: "Ann", own: true };
  const view: PartyGuestState = {
    active: true, partyName: "Test", status: "playing", nowPlaying: { ...item, duration: 25, position: 21 },
    queue: [{ ...item, entryId: "b" }, { ...item, entryId: "c", own: false }],
    you: { name: "Ann", queued: 1, limit: 3, nextAddInSeconds: 0, canAdd: true, reason: null, votedToSkip: false },
    capabilities: { version: 1, sources: ["deezer"], savedLibrary: false, playlists: 0,
      catalogPages: true, lyrics: false, beats: false, pause: false, skip: "vote", playNext: false,
      add: true, removeOwn: true, manageParty: false, speaker: false },
    skip: { mode: "vote", votes: 1, needed: 2 },
  };
  const record = vi.fn();
  const send = vi.fn(async (tool: string, _args: Record<string, unknown>): Promise<unknown> =>
    tool === "get_party_state" ? structuredClone(view) : { partyId: "p", revision: 11 });
  let now = 0;
  const player = new PartyPlayer(<T>(tool: string, args: Record<string, unknown>) => send(tool, args) as Promise<T>, record, () => now);
  return { player, send, view, record, advance: () => now += 5000 };
}

it("clamps the remote clock, reconciles repeats and records only heard occurrences", async () => {
  const { player, advance, view, record, send } = fixture();
  await player.refresh();
  advance();
  expect(player.state?.position).toBe(25);
  view.nowPlaying = { ...view.nowPlaying!, entryId: "b", paused: true, position: 2 };
  await player.refresh();
  advance();
  expect(player.state).toMatchObject({ position: 2, entryId: "b", paused: true });
  expect(record).toHaveBeenCalledTimes(1);
  view.nowPlaying.paused = false;
  await player.refresh();
  advance();
  send.mockRejectedValueOnce(new Error("offline"));
  await player.refresh();
  advance();
  expect(player.state).toMatchObject({ connected: false, position: 7 });
  expect(player.actions).toEqual({});
  await player.refresh();
  expect(record).toHaveBeenCalledTimes(2);
  expect(record).toHaveBeenLastCalledWith(expect.objectContaining({ id: "same" }), "Test");
});

it("denies unsupported actions, limits, duplicates and radio, and does not replay an uncertain vote", async () => {
  const { player, view, send } = fixture();
  expect(allowedFrom({ kind: "party", permissions: null })).toMatchObject({ fullControl: false, search: false, downloadOnServer: false });
  expect(player.actions).toEqual({});
  await player.refresh();
  expect(player.supports({ action: "queue", tracks: [{ provider: "radio" } as Track], mode: "append" })).toBe(false);
  expect(player.supports({ action: "remove", index: 0 })).toBe(false);
  expect(player.supports({ action: "remove", index: 2 })).toBe(false);
  expect(player.actions.pause).toBeUndefined();
  expect(player.actions.playNext).toBeUndefined();
  send.mockRejectedValueOnce(new Error("offline"));
  const vote = player.command({ action: "next" });
  expect(player.supports({ action: "next" })).toBe(false);
  await expect(vote).rejects.toThrow("offline");
  expect(send.mock.calls.filter(([tool]) => tool === "party_vote_skip")).toHaveLength(1);
  Object.assign(view.you!, { votedToSkip: true, nextAddInSeconds: 8, canAdd: false });
  await player.refresh();
  expect(player.actions.next?.label).toBe("Voted");
  expect(player.blocked).toBe("You can add again in 8 s");
  expect(player.actions.play).toBeUndefined();
  view.capabilities!.skip = "off";
  await player.refresh();
  expect(player.actions.next).toBeUndefined();
  view.capabilities!.skip = "direct";
  await player.refresh();
  expect(player.actions.next?.label).toBe("Skip");
  await player.command({ action: "next" });
  expect(send).toHaveBeenCalledWith("party_vote_skip", {});
});

it("uses the current party revision for delegated pause and drop and never grants owner tools", async () => {
  const { player, view, send } = fixture();
  view.capabilities!.manageParty = true;
  await player.refresh();
  expect(player.page.hostTools).toBe(false);
  await player.command({ action: "pause" });
  await player.command({ action: "next" });
  await player.command({ action: "remove", index: 2 });
  for (const args of [{ action: "pause", entryId: "a", paused: true }, { action: "drop", entryId: "a" }, { action: "drop", entryId: "c" }]) {
    expect(send).toHaveBeenCalledWith("party_control", { ...args, partyId: "p", revision: 11 });
  }
});

it("adds once on browsers without AbortSignal.throwIfAborted", async () => {
  const { player, send } = fixture();
  await player.refresh();
  const descriptor = Object.getOwnPropertyDescriptor(AbortSignal.prototype, "throwIfAborted");
  try {
    Reflect.deleteProperty(AbortSignal.prototype, "throwIfAborted");
    await player.command({ action: "queue", tracks: [player.state!.track!], mode: "append" }, new AbortController().signal);
    expect(send.mock.calls.filter(([tool]) => tool === "party_add_to_queue")).toEqual([["party_add_to_queue", { trackId: "same" }]]);
  } finally {
    if (descriptor) Object.defineProperty(AbortSignal.prototype, "throwIfAborted", descriptor);
  }
});

it("offers only the ended session's playlist even when the previous party had the same name", async () => {
  for (const songs of [1, 0]) {
    const { player, view } = fixture();
    view.history = [{ id: "1", title: "Song", artist: "Band", addedBy: "Ann" }].slice(0, songs);
    await player.refresh();
    view.active = false;
    await player.refresh();
    expect(player.playlist?.tracks ?? []).toEqual(view.history);
    if (!songs) expect(player.playlist).toBeNull();
  }
});

it("drops stale reads, including a poll that returns after removal", async () => {
  const { player, view, send } = fixture();
  let finish!: (value: PartyGuestState) => void;
  send.mockImplementationOnce(() => new Promise(resolve => finish = resolve));
  const pending = player.refresh();
  send.mockRejectedValueOnce({ status: 401 });
  await player.refresh();
  finish(view);
  await pending;
  expect(player.state).toBeNull();
  expect(player.ended).toContain("no longer");
  expect(player.actions).toEqual({});
});

it("waits for the browser report and allows removing the first song until then", async () => {
  const { player, view, record, send } = fixture();
  Object.assign(view.nowPlaying!, { started: false, removable: true });
  await player.refresh();
  expect(record).not.toHaveBeenCalled();
  const remove = { action: "remove", index: 0 } as const;
  await player.command(remove);
  expect(send).toHaveBeenCalledWith("party_control", expect.objectContaining({ action: "removeOwn", entryId: "a" }));
  Object.assign(view.nowPlaying!, { started: true, removable: false });
  await player.refresh();
  expect(player.supports(remove)).toBe(false);
  expect(record).toHaveBeenCalledOnce();
});

it("writes a full party log once until it changes", async () => {
  const { player, view } = fixture();
  localStorage.clear();
  const write = vi.spyOn(Storage.prototype, "setItem");
  try {
    view.history = Array.from({ length: 500 }, (_, i) => ({ id: String(i), title: "Song", artist: "A", addedBy: null }));
    await player.refresh();
    await player.refresh();
    expect(write).toHaveBeenCalledOnce();
    view.history[0]!.title = "Updated";
    await player.refresh();
    expect(write).toHaveBeenCalledTimes(2);
  } finally { write.mockRestore(); }
});
