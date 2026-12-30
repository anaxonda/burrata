// @vitest-environment jsdom
// @ts-expect-error Use the browser runtime in jsdom
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const h = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("./lib/api", () => ({ capabilities: () => ({ web: true }), call: vi.fn() }));
vi.mock("./lib/transport", () => ({ transport: () => ({ callTool: h.call }) }));
import PartySpeaker from "./PartySpeaker.svelte";

let instance: unknown;
afterEach(() => { unmount(instance); document.body.innerHTML = ""; });

it("says in plain words, in the starter's sheet, why a song was not added", async () => {
  const roles = { partyId: "p", revision: 1, isHost: true, isSpeaker: true, speakerControl: "host", output: { prepare: false, release: false, remote: true, target: null } };
  h.call.mockImplementation(async (_tool: string, args: { action: string }) => {
    if (args.action === "add") throw Object.assign(new Error("That track is not available"), { code: "NOT_FOUND" });
    return { ...roles, playback: { nowPlaying: null } };
  });
  instance = mount(PartySpeaker, { target: document.body, props: { starter: true, trackId: "private" } });
  await vi.waitFor(() => expect(h.call).toHaveBeenCalled());
  (instance as { show(): void }).show();
  await tick();
  [...document.querySelectorAll("button")].find((b) => b.textContent === "Add to party")!.click();
  await vi.waitFor(() => expect(document.querySelector("dialog [role=alert]")?.textContent).toContain("can’t be added"));
});

it("stops the starter poll only on confirmed departure", async () => {
  vi.useFakeTimers();
  try {
    const onGone = vi.fn();
    h.call.mockReset().mockRejectedValueOnce(new Error("offline")).mockRejectedValue({ code: "NOT_FOUND" });
    instance = mount(PartySpeaker, { target: document.body, props: { starter: true, onGone } });
    await tick();
    await vi.advanceTimersByTimeAsync(18000);
    expect(h.call).toHaveBeenCalledTimes(2);
    expect(onGone).toHaveBeenCalledOnce();
  } finally { vi.useRealTimers(); }
});

it("shows only the current host request and clears speaker notices on recovery for a starter", async () => {
  vi.useFakeTimers();
  try {
    const state = { partyId: "p", revision: 1, isHost: true, isSpeaker: false,
      speakerName: "Server" as string | null, outputError: "", output: { remote: false },
      request: "a" as string | null, members: [{ id: "a", name: "Ann" }, { id: "b", name: "Jo" }],
      playback: { nowPlaying: null }, settings: { hostName: "Night" } };
    h.call.mockImplementation(async () => structuredClone(state));
    instance = mount(PartySpeaker, { target: document.body, props: { starter: true } });
    const poll = () => vi.advanceTimersByTimeAsync(1800);
    const bar = () => document.querySelector(".party-bar strong")?.textContent;
    await vi.advanceTimersByTimeAsync(0);
    expect(bar()).toBe("Ann wants to be host.");
    document.querySelector<HTMLButtonElement>('.party-bar [aria-label="Close"]')!.click();
    state.revision++;
    await poll();
    expect(bar()).toBeUndefined();
    (instance as { show(): void }).show();
    await vi.advanceTimersByTimeAsync(0);
    const refuse = [...document.querySelectorAll<HTMLButtonElement>("dialog button")].find(b => b.textContent === "Refuse")!;
    const stale = structuredClone(state);
    let finishPoll!: () => void;
    h.call.mockImplementationOnce(() => new Promise(resolve => { finishPoll = () => resolve(stale); }));
    await poll();
    state.revision++;
    state.request = null;
    refuse.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(bar()).toBeUndefined();
    expect(document.querySelector("dialog")?.textContent).not.toContain("Refuse");
    document.querySelector<HTMLButtonElement>('dialog [aria-label="Close"]')!.click();
    finishPoll();
    await vi.advanceTimersByTimeAsync(0);
    expect(bar()).toBeUndefined();
    // No speaker poll saw the empty interval.
    state.request = "a";
    state.revision++;
    await poll();
    expect(bar()).toBe("Ann wants to be host.");
    document.querySelector<HTMLButtonElement>('.party-bar [aria-label="Close"]')!.click();
    state.request = "b";
    await poll();
    expect(bar()).toBe("Jo wants to be host.");
    state.request = null;
    await poll();
    expect(bar()).toBeUndefined();
    state.request = "a";
    await poll();
    expect(bar()).toBe("Ann wants to be host.");
    state.isHost = false;
    await poll();
    expect(bar()).toBeUndefined();
    state.speakerName = null;
    await poll();
    expect(bar()).toBe("Speaker disconnected.");
    state.speakerName = "Server";
    await poll();
    expect(bar()).toBeUndefined();
    state.outputError = "The speaker did not respond. Playback has not moved.";
    await poll();
    expect(bar()).toBe(state.outputError);
    state.outputError = "";
    await poll();
    expect(bar()).toBeUndefined();
  } finally { vi.useRealTimers(); }
});
