// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the components to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import * as phone from "./lib/phone.svelte";
import ListStatusLine from "./ListStatusLine.svelte";

let instance: ReturnType<typeof mount> | undefined;
afterEach(() => { if (instance) void unmount(instance); instance = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });

it.each([[true, null], [false, "Reset"]] as const)("has no summary row on a phone (phone: %s)", async (isPhone, reset) => {
  vi.spyOn(phone, "isPhone").mockReturnValue(isPhone);
  const target = document.body.appendChild(document.createElement("div"));
  instance = mount(ListStatusLine, { target, props: { active: 1, shown: 3, onClear: () => {} } });
  await tick();
  expect(target.querySelector("button")?.textContent ?? null).toBe(reset);
});
