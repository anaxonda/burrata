// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { MyPermissions } from "./lib/my-permissions";
// @ts-expect-error Match the runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import GuestStartParty from "./GuestStartParty.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.replaceChildren(); });

function render(me: MyPermissions | null, start = vi.fn(async () => ({ active: true }))) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(GuestStartParty, { target, props: { me, start } });
  cleanup = () => void unmount(instance);
  return target;
}

const permissions: NonNullable<MyPermissions["permissions"]> = {
  library: { mode: "none" }, searchOnline: false, playback: "none", browserPlaylists: false,
  savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" },
  saveToDevice: false, downloadOnServer: false, canStartParty: true,
};

describe("ordinary guest party start", () => {
  it.each(["owner", "device", "party"] as const)("does not give the %s session this action", (kind) => {
    expect(render({ kind, permissions }).querySelector("button")).toBeNull();
  });

  it.each([undefined, false])("does not expose the action without a grant (%s)", (canStartParty) => {
    expect(render({ kind: "guest", permissions: { ...permissions, canStartParty } }).querySelector("button")).toBeNull();
  });

  it("starts only once while busy and confirms without exposing an invite", async () => {
    const start = vi.fn(async () => ({ active: true, link: "private fixture invite" }));
    const target = render({ kind: "guest", permissions }, start);
    const button = target.querySelector("button")!;
    button.click();
    button.click();
    await Promise.resolve(); await tick();
    expect(start).toHaveBeenCalledTimes(1);
    expect(target.querySelector('[role="status"]')?.textContent).toBe("Party started on the host.");
    expect(target.textContent).not.toContain("private fixture invite");
  });
});
