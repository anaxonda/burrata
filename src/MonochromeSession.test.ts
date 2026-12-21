// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import MonochromeSession from "./MonochromeSession.svelte";
import { claimMonochromeNotice, resetMonochromeNotice } from "./lib/monochrome-notice";

let app: ReturnType<typeof mount> | undefined;
const show = async (verified: boolean) => {
  const call = vi.fn(async (command: string) => command === "get_monochrome_verification" ? { verified } : undefined);
  app = mount(MonochromeSession, { target: document.body, props: { call: call as never } });
  await tick(); await Promise.resolve(); await new Promise(resolve => setTimeout(resolve)); await tick();
  return call;
};

describe("Monochrome session", () => {
  beforeEach(() => localStorage.clear());
  afterEach(() => { if (app) void unmount(app); app = undefined; document.body.innerHTML = ""; });

  it("shows the notice once until a new session was obtained", () => {
    expect(claimMonochromeNotice()).toBe(true);
    expect(claimMonochromeNotice()).toBe(false);
    resetMonochromeNotice();
    expect(claimMonochromeNotice()).toBe(true);
  });

  it("offers Renew without a valid session", async () => {
    const call = await show(false);
    document.querySelector("button")!.click();
    expect(call).toHaveBeenCalledWith("open_monochrome_verification");
  });

  it("shows nothing while the session is valid", async () => {
    await show(true);
    expect(document.querySelector("button")).toBeNull();
  });
});
