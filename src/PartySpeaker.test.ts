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

it("says in plain words, in the starter's bar, why a song was not added", async () => {
  const roles = { partyId: "p", revision: 1, isHost: true, isSpeaker: true, speakerControl: "host", output: { prepare: false, release: false, remote: true, target: null } };
  h.call.mockImplementation(async (_tool: string, args: { action: string }) => {
    if (args.action === "add") throw Object.assign(new Error("That track is not available"), { code: "NOT_FOUND" });
    return roles;
  });
  instance = mount(PartySpeaker, { target: document.body, props: { starter: true, trackId: "private" } });
  await vi.waitFor(() => expect(document.querySelector("[data-testid=party-starter-bar]")).not.toBeNull());
  await tick();
  [...document.querySelectorAll("button")].find((b) => b.textContent === "Add to party")!.click();
  await vi.waitFor(() => expect(document.querySelector("[data-testid=party-starter-bar] [role=alert]")?.textContent).toContain("can’t be added"));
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
