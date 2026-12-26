// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";
import { restoreFocusTo, lastInputModality } from "./restore-focus";

afterEach(() => { document.body.innerHTML = ""; });
const button = () => { const b = document.createElement("button"); document.body.appendChild(b); return b; };

it("pointer path: focus is not returned to the opener, and an already-focused opener is blurred (no ring, no :focus-within pin)", () => {
  const b = button();
  document.dispatchEvent(new Event("pointerdown"));
  expect(lastInputModality()).toBe("pointer");
  b.focus(); restoreFocusTo(b);
  expect(document.activeElement).toBe(document.body);
  const c = button(); restoreFocusTo(c);
  expect(document.activeElement).toBe(document.body);
});
it("keyboard path: focus returns to the opener so the ring and visible controls stay", () => {
  const b = button();
  document.dispatchEvent(new Event("keydown"));
  expect(lastInputModality()).toBe("keyboard");
  restoreFocusTo(b);
  expect(document.activeElement).toBe(b);
});
it("ignores a removed opener", () => {
  const b = button(); b.remove(); expect(() => restoreFocusTo(b)).not.toThrow();
});
it("draws focus rings only after the keyboard moved focus: Tab or a navigation key, not a shortcut", () => {
  const key = (type: string, name: string) => document.dispatchEvent(new KeyboardEvent(type, { key: name }));
  const rings = () => document.documentElement.dataset.input;
  const b = button();
  document.dispatchEvent(new Event("pointerdown"));
  key("keydown", " "); key("keyup", " ");
  key("keydown", "ArrowRight"); key("keyup", "ArrowRight"); // seeking: focus stays put
  expect(rings()).toBe("pointer");
  key("keydown", "ArrowDown"); b.focus(); key("keyup", "ArrowDown");
  expect(rings()).toBe("keyboard");
  document.dispatchEvent(new Event("pointerdown"));
  key("keydown", "Tab");
  expect(rings()).toBe("keyboard");
});
