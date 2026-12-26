// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount, flushSync } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SettingChoice from "./SettingChoice.svelte";

const options = [{ value: "dark", label: "Dark" }, { value: "light", label: "Light" }];

it("shows the current value, opens a menu instead of a native select, and reports the pick", () => {
  const onchange = vi.fn();
  const instance = mount(SettingChoice, { target: document.body, props: { id: "theme", label: "Theme", value: "dark", options, onchange } });
  expect(document.querySelector("select")).toBeNull();
  const button = document.querySelector<HTMLButtonElement>("#theme")!;
  expect(button.getAttribute("aria-label")).toBe("Theme: Dark");
  expect(button.getAttribute("aria-expanded")).toBe("false");
  button.click(); flushSync();
  expect(button.getAttribute("aria-expanded")).toBe("true");
  // Only the chosen option carries the tick.
  const ticked = [...document.querySelectorAll<HTMLButtonElement>("[data-action]")].filter(item => item.querySelector("svg *"));
  expect(ticked.map(item => item.dataset.action)).toEqual(["dark"]);
  const light = [...document.querySelectorAll<HTMLButtonElement>("button")].find(item => item !== button && item.textContent?.includes("Light"))!;
  light.click(); flushSync();
  expect(onchange).toHaveBeenCalledWith("light");
  expect(button.getAttribute("aria-expanded")).toBe("false");
  unmount(instance);
});

// A settings row is a <label>, and the menu is rendered inside it: a click in the menu must not press the trigger again.
it.each([["popover", 1024], ["bottom sheet", 390]])("stays closed when its row is a label (%s)", (_layout, width) => {
  const was = window.innerWidth;
  window.innerWidth = width;
  const row = document.body.appendChild(document.createElement("label"));
  const onchange = vi.fn();
  const instance = mount(SettingChoice, { target: row, props: { id: "theme", label: "Theme", value: "dark", options, onchange } });
  const button = row.querySelector<HTMLButtonElement>("#theme")!;
  const open = () => { button.click(); flushSync(); return row.querySelector("dialog")!; };
  const click = (element: Element) => {
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    element.dispatchEvent(event); flushSync();
    return event;
  };
  // Outside (the backdrop is the dialog itself).
  click(open());
  expect(row.querySelector("dialog")).toBeNull();
  // The x and a choice: WebKitGTK forwards even button clicks to the label unless they are cancelled.
  open();
  expect(click(row.querySelector('[aria-label="Close Theme"]')!).defaultPrevented).toBe(true);
  expect(row.querySelector("dialog")).toBeNull();
  open();
  expect(click(row.querySelector('[data-action="light"]')!).defaultPrevented).toBe(true);
  expect(onchange).toHaveBeenCalledWith("light");
  expect(row.querySelector("dialog")).toBeNull();
  unmount(instance); row.remove(); window.innerWidth = was;
});
