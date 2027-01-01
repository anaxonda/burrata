// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { INTERFACE_FONTS, INTERFACE_FONT_KEY, loadInterfaceFont, saveInterfaceFont } from "./interface-font";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

it("round-trips only available fonts and clears the preference on Theme default", () => {
  expect(loadInterfaceFont()).toBe("theme");
  for (const { value } of INTERFACE_FONTS) {
    saveInterfaceFont(value);
    expect(loadInterfaceFont()).toBe(value);
  }
  saveInterfaceFont("theme");
  expect(localStorage.getItem(INTERFACE_FONT_KEY)).toBeNull();
  localStorage.setItem(INTERFACE_FONT_KEY, "unknown font");
  expect(loadInterfaceFont()).toBe("theme");
});

it("still lets the caller apply a choice when system storage is inaccessible", () => {
  const inaccessible = () => { throw new DOMException("Storage unavailable", "SecurityError"); };
  for (const operation of ["getItem", "setItem", "removeItem"] as const) vi.spyOn(Storage.prototype, operation).mockImplementation(inaccessible);
  expect(loadInterfaceFont()).toBe("theme");
  expect(() => saveInterfaceFont("condensed")).not.toThrow();
  expect(() => saveInterfaceFont("theme")).not.toThrow();
});
