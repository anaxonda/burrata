// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const linkCall = vi.hoisted(() => vi.fn());
vi.mock("./lib/download-link.svelte", async () => ({ ...(await vi.importActual<object>("./lib/download-link.svelte")), linkCall }));
import LinkedMatchPicker from "./LinkedMatchPicker.svelte";
import { filterCandidates, peerAvailability } from "./lib/download-source-chooser";
import type { Candidate } from "./lib/types";

const peer = (id: string, extra: Partial<Candidate> & Record<string, unknown> = {}) => ({
  key: `slskd:${id}`, id, provider: "slskd", url: "", title: id, uploader: "peer", durationSeconds: 200, permission: "allowed", confidence: "high", score: 1, official: false,
  reasons: ["availability:free-upload-slot"], formats: [{ id: "f", codec: "flac", extension: "flac", lossless: true }],
  source: { kind: "soulseek", username: "peer", filename: `${id}.flac`, size_bytes: 30_000_000 }, ...extra,
}) as unknown as Candidate & { key: string };
const settle = async () => { for (let i = 0; i < 6; i++) { await Promise.resolve(); await tick(); } };

describe("Choose a match on the linked server", () => {
  it("asks the server for the chosen source and returns its key when a match is picked", async () => {
    linkCall.mockResolvedValue({ items: [peer("a"), peer("b")] });
    const onPick = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const component = mount(LinkedMatchPicker, { target, props: { track: { artist: "A", title: "T" }, source: "slskd", serverName: "junco", onPick } });
    await settle();
    expect(linkCall).toHaveBeenCalledWith("candidates", expect.objectContaining({ providerId: "slskd", track: { artist: "A", title: "T" } }));
    expect(target.textContent).toContain("Matches found by junco");
    target.querySelector<HTMLButtonElement>("button.candidate")!.click(); await settle();
    expect(onPick).toHaveBeenLastCalledWith(expect.objectContaining({ key: "slskd:a" }));
    unmount(component); target.remove();
  });

  it("searches every source for Best and folds long groups", async () => {
    linkCall.mockReset();
    linkCall.mockImplementation(async (_a: string, args: { providerId: string }) => ({ items: args.providerId === "slskd" ? Array.from({ length: 8 }, (_, i) => peer(`p${i}`)) : [] }));
    const target = document.createElement("div"); document.body.append(target);
    const component = mount(LinkedMatchPicker, { target, props: { track: { artist: "A", title: "T" }, source: "best", serverName: "junco", onPick: vi.fn() } });
    await settle();
    expect(linkCall).toHaveBeenCalledTimes(5);
    expect(target.querySelectorAll("button.candidate").length).toBe(5);
    target.querySelector<HTMLButtonElement>(".fold-toggle")!.click(); await settle();
    expect(target.querySelectorAll("button.candidate").length).toBe(8);
    unmount(component); target.remove();
  });
});

describe("candidate filters", () => {
  const list = [
    peer("flac"),
    peer("mp3-low", { formats: [{ id: "m", codec: "mp3", extension: "mp3", bitrate: 128, lossless: false }], reasons: ["availability:queued-remotely", "availability:queue-length:40"], source: { kind: "soulseek", username: "slowpeer", filename: "x.mp3", size_bytes: 4_000_000 } }),
  ];
  it("filters by format, bitrate, size, user, free slot and queue", () => {
    expect(filterCandidates(list, { losslessOnly: true }).map(c => c.id)).toEqual(["flac"]);
    expect(filterCandidates(list, { minBitrate: "256" }).map(c => c.id)).toEqual(["flac"]);
    expect(filterCandidates(list, { maxSizeMb: "10" }).map(c => c.id)).toEqual(["mp3-low"]);
    expect(filterCandidates(list, { user: "SLOW" }).map(c => c.id)).toEqual(["mp3-low"]);
    expect(filterCandidates(list, { freeSlotOnly: true }).map(c => c.id)).toEqual(["flac"]);
    expect(filterCandidates(list, { maxQueue: "10" }).map(c => c.id)).toEqual(["flac"]);
    expect(filterCandidates(list, {}).length).toBe(2);
    expect(peerAvailability(list[1])).toEqual({ freeSlot: false, queue: 40 });
  });
});
