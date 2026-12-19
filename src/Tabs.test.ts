// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount, flushSync } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
import Tabs from "./Tabs.svelte";

const items = [{ id: "a", label: "Alpha" }, { id: "b", label: "Beta", disabled: true }, { id: "c", label: "Gamma", badge: "new" }];

it("renders an accessible tablist with roving tabindex and skips disabled tabs on arrow keys", () => {
  const target = document.createElement("div");
  document.body.append(target);
  const onchange = vi.fn();
  const instance = mount(Tabs, { target, props: { items, value: "a", onchange, label: "Sections" } });
  const list = target.querySelector('[role="tablist"]')!;
  expect(list.getAttribute("aria-label")).toBe("Sections");
  const tabs = [...target.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
  expect(tabs.map(tab => tab.getAttribute("aria-selected"))).toEqual(["true", "false", "false"]);
  expect(tabs.map(tab => tab.tabIndex)).toEqual([0, -1, -1]);
  expect(tabs[2]!.querySelector('[aria-label="new"]')).not.toBeNull();
  tabs[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  expect(onchange).toHaveBeenLastCalledWith("c");
  tabs[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
  expect(onchange).toHaveBeenLastCalledWith("c");
  tabs[1]!.click();
  tabs[0]!.click();
  expect(onchange).toHaveBeenCalledTimes(2);
  tabs[2]!.click();
  expect(onchange).toHaveBeenCalledTimes(3);
  flushSync();
  unmount(instance);
  target.remove();
});
