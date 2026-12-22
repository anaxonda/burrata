// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";

const state = { phone: false };
vi.mock("./lib/server-downloads", () => ({
  destinationAvailability: () => ({ server: true, device: false }),
  offersDestinationChoice: () => false,
  hostIsThisPhone: () => state.phone,
}));
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import DownloadDestination from "./DownloadDestination.svelte";

async function render(phone: boolean): Promise<string> {
  state.phone = phone;
  const target = document.createElement("div");
  document.body.append(target);
  const component = mount(DownloadDestination, { target, props: {} });
  await tick();
  const text = target.textContent ?? "";
  unmount(component);
  return text;
}

describe("DownloadDestination note", () => {
  it("says the download lands on this phone on the phone's own host and on the server elsewhere", async () => {
    expect(await render(true)).toContain("saved to your library on this phone");
    expect(await render(false)).toContain("runs on the server");
  });
});
