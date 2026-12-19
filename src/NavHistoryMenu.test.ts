// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import NavHistoryMenu from "./NavHistoryMenu.svelte";
import * as phoneLayout from "./lib/phone.svelte";

afterEach(() => { document.body.innerHTML = ""; vi.restoreAllMocks(); });
const entries = [
  { n: 0, kind: "library" as const, title: "Tracks", current: true },
  { n: 1, kind: "artist" as const, title: "Aurora Vale", current: false },
  { n: 2, kind: "search" as const, title: 'Search "blue"', current: false },
];

describe("NavHistoryMenu", () => {
  for (const phone of [false, true]) {
    it(`lists pages, marks the current one and jumps on choice (${phone ? "phone sheet" : "popover"})`, async () => {
      vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
      const onPick = vi.fn(), onClose = vi.fn();
      const instance = mount(NavHistoryMenu, { target: document.body, props: { title: "Back to", entries, anchor: { x: 10, y: 10 }, onPick, onClose } });
      await tick();
      const rows = [...document.querySelectorAll<HTMLButtonElement>(".nav-history-row")];
      expect(rows.map(row => row.querySelector(".nav-history-title")?.textContent)).toEqual(["Tracks", "Aurora Vale", 'Search "blue"']);
      expect(rows[0]!.getAttribute("aria-current")).toBe("page");
      rows[2]!.click();
      expect(onPick).toHaveBeenCalledWith(2);
      if (!phone) { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); expect(onClose).toHaveBeenCalled(); }
      unmount(instance);
    });
  }
});
