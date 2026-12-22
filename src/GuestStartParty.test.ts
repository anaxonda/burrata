// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import GuestStartParty from "./GuestStartParty.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.replaceChildren(); });

function render(allowed: boolean, start = vi.fn(async () => ({ active: true }))) {
  const target = document.createElement("div");
  document.body.append(target);
  const notify = vi.fn();
  const instance = mount(GuestStartParty, { target, props: { allowed, start, notify, buttonClass: "dropdown-option" } });
  cleanup = () => void unmount(instance);
  return { target, notify };
}

describe("ordinary guest party start", () => {
  it("is not offered without the grant or a host that can run a party", () => {
    expect(render(false).target.querySelector("button")).toBeNull();
  });

  it("starts only once while busy and confirms without exposing an invite", async () => {
    const start = vi.fn(async () => ({ active: true, link: "private fixture invite" }));
    const { target, notify } = render(true, start);
    const button = target.querySelector("button")!;
    button.click();
    button.click();
    await Promise.resolve(); await tick();
    expect(start).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith("Party started on the host.", false);
    expect(target.textContent).not.toContain("private fixture invite");
  });
});
