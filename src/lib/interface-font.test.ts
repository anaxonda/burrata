// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { INTERFACE_FONTS, INTERFACE_FONT_KEY, interfaceFontChoices, loadInterfaceFont, saveInterfaceFont, type InterfaceFont } from "./interface-font";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

it("round-trips only available fonts and clears the preference on App default", () => {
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

it("leaves Condensed out where no narrow face is installed, and keeps a saved choice nameable", () => {
  const labels = (current: InterfaceFont, installed: boolean) => interfaceFontChoices(current, () => installed).map(option => option.label);
  expect(labels("theme", true)).toContain("Condensed");
  expect(labels("theme", false)).not.toContain("Condensed");
  expect(labels("condensed", false)).toContain("Condensed (not on this device)");
  expect(labels("theme", false).slice(0, 3)).toEqual(["App default", "Easy to read", "System"]);
});
