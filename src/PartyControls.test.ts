// @vitest-environment jsdom
// @ts-expect-error Use the browser runtime in jsdom
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const h = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("./lib/api", () => ({ capabilities: () => ({ web: true }), call: vi.fn() }));
vi.mock("./lib/transport", () => ({ transport: () => ({ callTool: h.call }) }));
import PartyControls from "./PartyControls.svelte";
import { answerConfirm } from "./lib/confirm.svelte";

let instance: unknown;
afterEach(() => { unmount(instance); document.body.innerHTML = ""; h.call.mockReset(); });
async function settle() { await new Promise(r => setTimeout(r, 0)); await tick(); }
function button(label: string) {
  return [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === label)!;
}
async function open(owner: boolean, isHost: boolean, remote = false) {
  Object.assign(window, { innerWidth: 320, innerHeight: 458 });
  const summary = { isHost, isSpeaker: false };
  const view = {
    ...summary, actor: owner ? "server" : "a", revision: 19, partyId: "party", hostControl: "everyone",
    host: isHost ? "a" : "b", hostName: "Ann", speakerName: remote ? "Lee" : "Server", request: isHost ? "b" : null,
    members: [{ id: "b", name: "Lee", connected: true }], output: { remote },
    playback: { nowPlaying: { entryId: "now", track: { title: "First" } }, queue: [{ entryId: "later", track: { title: "Later" } }] },
    settings: { queueLimit: 3, skipMode: "vote" },
  };
  h.call.mockResolvedValue(view);
  instance = mount(PartyControls, { target: document.body, props: { owner, summary } });
  document.querySelector<HTMLButtonElement>("[data-testid=party-controls-open]")!.click();
  await settle();
  expect(document.body.textContent).toContain(remote ? "Speaker · Lee" : "Speaker · Server");
  expect(document.body.textContent).not.toContain("Play here");
}
it.each([
  ["Pause", "pause", { entryId: "now", paused: true }],
  ["Skip", "drop", { entryId: "now" }],
  ["Remove", "drop", { entryId: "later" }],
  ["Make host", "give", { target: "b" }],
  ["Approve", "approve", { target: "b" }],
  ["Refuse", "refuse", {}],
  ["Take back host", "reclaim", {}],
  ["Ask to be host", "request", {}],
] as const)("sends %s through the party role without taking speakers", async (label, action, args) => {
  await open(action === "reclaim", !["reclaim", "request"].includes(action));
  button(label).click();
  await settle();
  expect(h.call).toHaveBeenCalledWith("party_control", { partyId: "party", revision: 19, action, ...args });
  expect(h.call.mock.calls.every(([tool]) => tool === "party_control")).toBe(true);
});

it("keeps guest host edits in the party and hides owner library grants", async () => {
  await open(false, true);
  button("Party permissions").click();
  await settle();
  expect(document.querySelector("[data-testid=party-saved-music]")).toBeNull();
  document.querySelector<HTMLInputElement>("[data-testid=party-single-skip]")!.click();
  await settle();
  button("Save").click();
  await settle();
  expect(h.call).toHaveBeenCalledWith("party_control", { partyId: "party", revision: 19, action: "settings", settings: { singleGuestSkip: false } });
  expect(h.call.mock.calls.every(([tool]) => tool === "party_control")).toBe(true);
});

it("lets the owner return the current occurrence to server speakers without taking host", async () => {
  await open(true, false, true);
  const move = button("Use server speakers");
  move.focus();
  expect(document.activeElement).toBe(move);
  move.click();
  await settle();
  expect(h.call).toHaveBeenCalledWith("party_control", {
    partyId: "party", revision: 19, action: "move", target: "server", entryId: "now",
  });
});

it("does not offer server or browser speaker takeover to a guest host", async () => {
  await open(false, true, true);
  expect(button("Use server speakers")).toBeUndefined();
  expect(button("Play here")).toBeUndefined();
});

it("clears the server's other queue only after the owner agrees", async () => {
  await open(true, false, true);
  const view = await h.call.mock.results[0]!.value;
  view.output = { remote: true, otherQueue: true };
  unmount(instance); document.body.innerHTML = "";
  instance = mount(PartyControls, { target: document.body, props: { owner: true, summary: { isHost: false, isSpeaker: false } } });
  document.querySelector<HTMLButtonElement>("[data-testid=party-controls-open]")!.click();
  await settle();
  const moves = () => h.call.mock.calls.filter(([, args]) => args.action === "move");
  button("Use server speakers").click();
  await settle();
  answerConfirm(false);
  await settle();
  expect(moves()).toEqual([]);
  button("Use server speakers").click();
  await settle();
  answerConfirm(true);
  await settle();
  expect(moves()).toEqual([["party_control", { action: "move", partyId: "party", revision: 19, target: "server", entryId: "now", clearQueue: true }]]);
});
