// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount, flushSync } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import ListRow from "./ListRow.svelte";

let instance: ReturnType<typeof mount> | undefined;
afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; });
const render = (props: Record<string, unknown>) => { instance = mount(ListRow, { target: document.body, props: { title: "Row", ...props } }); flushSync(); };

it("shows title, subtitle, meta and a glyph; the main area is a button only when it can be clicked", () => {
  render({ title: "Night Drive", subtitle: "Aurora Vale", meta: "3:20", icon: "↓" });
  expect(document.querySelector(".phone-row-title")?.textContent).toBe("Night Drive");
  expect(document.querySelector(".phone-row-subtext")?.textContent).toBe("Aurora Vale");
  expect(document.querySelector(".phone-row-meta")?.textContent).toBe("3:20");
  expect(document.querySelector("button.phone-row-main")).toBeNull();
});

it("opens the same menu from the ⋯ button and from right click, and marks active and selected rows", () => {
  const onclick = vi.fn(), onmenu = vi.fn();
  render({ onclick, onmenu, menuLabel: "Actions for Row", active: true, selected: true, as: "li" });
  const row = document.querySelector(".list-row")!;
  expect(row.tagName).toBe("LI");
  expect(row.classList.contains("active") && row.classList.contains("selected")).toBe(true);
  document.querySelector<HTMLButtonElement>("button.phone-row-main")!.click();
  expect(onclick).toHaveBeenCalled();
  document.querySelector<HTMLButtonElement>('[aria-label="Actions for Row"]')!.click();
  expect(onmenu).toHaveBeenLastCalledWith(expect.objectContaining({ rect: expect.anything() }));
  row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 5, clientY: 6 }));
  expect(onmenu).toHaveBeenLastCalledWith({ x: 5, y: 6, rect: null });
});
