// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ListFilter from "./ListFilter.svelte";

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; });

it("shows the field directly on desktop", async () => {
  instance = mount(ListFilter, { target: document.body, props: { label: "Filter history" } });
  await tick();
  expect(document.querySelector('input[aria-label="Filter history"]')).not.toBeNull();
  expect(document.querySelector(".list-filter-toggle")).toBeNull();
});

it("collapses to a search icon on phones and expands on tap, then clears", async () => {
  instance = mount(ListFilter, { target: document.body, props: { compact: true, label: "Filter history" } });
  await tick();
  expect(document.querySelector("input")).toBeNull();
  document.querySelector<HTMLButtonElement>('button[aria-label="Filter history"]')!.click();
  await tick();
  const input = document.querySelector<HTMLInputElement>("input")!;
  expect(input).not.toBeNull();
  input.value = "abc"; input.dispatchEvent(new Event("input", { bubbles: true }));
  await tick();
  document.querySelector<HTMLButtonElement>(".list-filter-close")!.click();
  await tick();
  expect(document.querySelector("input")).toBeNull();
});

it("is not a span, so toolbar rules that hide direct-child spans (such as .table-tools > span) cannot hide it", async () => {
  instance = mount(ListFilter, { target: document.body, props: {} });
  await tick();
  expect(document.querySelector(".list-filter")?.tagName).toBe("DIV");
});
