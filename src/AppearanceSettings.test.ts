// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Use the same client signals as the compiled component.
import { get, set, state } from "svelte/internal/client";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/phone.svelte", async (original) => ({
  ...await original<typeof import("./lib/phone.svelte")>(),
  isPhone: () => window.innerWidth < 768,
}));
import AppearanceSettings from "./AppearanceSettings.svelte";
import { INTERFACE_FONT_KEY, loadInterfaceFont, saveInterfaceFont, type InterfaceFont } from "./lib/interface-font";
import { installNativeDropdowns } from "./lib/native-dropdown";
import { DEFAULT_PRINT_THEME, loadPrintTheme, PRINT_THEME_KEY, savePrintTheme, type PrintTheme } from "./lib/print-theme";

afterEach(() => localStorage.clear());

function press(target: HTMLElement, key: string): void {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

it.each([[true, 1024], [false, 320]] as const)("uses one local preset choice (host tools %s, width %s)", async (hostTools, width) => {
  const previousWidth = window.innerWidth;
  window.innerWidth = width;
  const target = document.createElement("div");
  target.className = "app-shell";
  document.body.append(target);
  const removeDropdowns = installNativeDropdowns(document.body);
  const clientRects = vi.spyOn(HTMLElement.prototype, "getClientRects")
    .mockReturnValue([new DOMRect(0, 0, 100, 30)] as unknown as DOMRectList);
  const preference = state(loadPrintTheme());
  const base = state("dark");
  const font = state(loadInterfaceFont());
  const onTheme = vi.fn((value: string) => set(base, value));
  const instance = mount(AppearanceSettings, {
    target,
    props: {
      get theme() { return get(base); },
      hostTools,
      onTheme,
      get printTheme() { return get(preference); },
      onPrintTheme(value: PrintTheme) {
        set(preference, value);
        savePrintTheme(value);
      },
      get interfaceFont() { return get(font); },
      onInterfaceFont(value: InterfaceFont) {
        set(font, value);
        saveInterfaceFont(value);
      },
    },
  });
  try {
    target.querySelector("details")!.open = true;
    const theme = target.querySelector<HTMLButtonElement>("#appearance-theme")!;
    const select = (name: string) => target.querySelector<HTMLButtonElement>(`button[aria-label^="${name}:"]`);
    const choose = async (preset: string) => {
      theme.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
      theme.focus();
      theme.click();
      await tick();
      const options = [...target.querySelectorAll<HTMLButtonElement>("dialog [data-action]")];
      expect(options.map(option => option.dataset.action)).toEqual(["system", "dark", "light", "print", "rave", "rave-dark", "okabe-ito", "monochrome", "monochrome-dark"]);
      expect(options.filter(option => option.getAttribute("aria-pressed") === "true")).toHaveLength(1);
      expect(target.querySelector(width === 320 ? "dialog.phone-sheet" : "dialog.action-menu")).not.toBeNull();
      const option = options.find(option => option.dataset.action === preset)!;
      if (preset === "monochrome-dark" && width > 320) {
        press(options[0]!, "End");
        expect(document.activeElement).toBe(option);
      }
      option.click();
      await tick();
      expect(target.querySelector("dialog")).toBeNull();
      expect(target.querySelector("#appearance-theme")).toBe(theme);
      await vi.waitFor(() => expect(document.activeElement).toBe(theme));
    };
    expect(theme.getAttribute("aria-label")).toBe("Theme: Dark");
    expect(theme.classList.contains("wrap-value")).toBe(true);
    expect(select("Print palette")).toBeNull();

    await choose("print");
    const pick = async (name: string, value: string) => {
      select(name)!.click();
      await tick();
      target.querySelector<HTMLButtonElement>(`dialog [data-action="${value}"]`)!.click();
      await tick();
    };
    await pick("Print palette", "rose");
    await pick("Button corners", "round");
    expect(loadPrintTheme()).toEqual({ enabled: true, palette: "rose", corners: "round" });

    await choose("rave");
    expect(theme.getAttribute("aria-label")).toBe("Theme: Rave");
    expect(loadPrintTheme()).toEqual({ enabled: false, palette: "rose", corners: "round", preset: "rave" });
    expect(select("Print palette")).toBeNull();

    await choose("rave-dark");
    expect(theme.getAttribute("aria-label")).toBe("Theme: Rave Dark");
    expect(loadPrintTheme().preset).toBe("rave-dark");
    await choose("okabe-ito");
    expect(theme.getAttribute("aria-label")).toBe("Theme: Okabe–Ito");
    expect(loadPrintTheme()).toEqual({ enabled: false, palette: "rose", corners: "round", preset: "okabe-ito" });
    expect(select("Print palette")).toBeNull();
    await choose("monochrome");
    expect(theme.getAttribute("aria-label")).toBe("Theme: Monochrome");
    await choose("monochrome-dark");
    expect(loadPrintTheme().preset).toBe("monochrome-dark");
    expect(localStorage.getItem("burrata.guest.theme")).toBeNull();

    const fontButton = target.querySelector<HTMLButtonElement>("#appearance-font")!;
    expect(fontButton.classList.contains("wrap-value")).toBe(true);
    const chooseFont = async (value: InterfaceFont) => {
      fontButton.focus();
      fontButton.click();
      await tick();
      target.querySelector<HTMLButtonElement>(`dialog [data-action="${value}"]`)!.click();
      await tick();
      await vi.waitFor(() => expect(document.activeElement).toBe(fontButton));
    };
    await chooseFont("serif");
    expect(fontButton.getAttribute("aria-label")).toBe("Interface font: Serif");
    expect(loadInterfaceFont()).toBe("serif");
    expect(onTheme).not.toHaveBeenCalled();
    expect(localStorage.getItem("burrata.guest.theme")).toBeNull();
    expect(loadPrintTheme().preset).toBe("monochrome-dark");

    await choose("print");
    expect(loadPrintTheme().palette).toBe("rose");
    expect(select("Print palette")).not.toBeNull();
    expect(loadPrintTheme().corners).toBe("round");
    expect(loadInterfaceFont()).toBe("serif");
    await chooseFont("theme");
    expect(fontButton.getAttribute("aria-label")).toBe("Interface font: App default");
    expect(localStorage.getItem(INTERFACE_FONT_KEY)).toBeNull();

    const reset = target.querySelector<HTMLButtonElement>('button[aria-label="Reset print theme"]')!;
    reset.focus();
    reset.click();
    await tick();
    expect(document.activeElement).toBe(theme);
    expect(theme.getAttribute("aria-label")).toBe("Theme: Dark");
    expect(select("Print palette")).toBeNull();
    expect(loadPrintTheme()).toEqual(DEFAULT_PRINT_THEME);
    expect(localStorage.getItem(PRINT_THEME_KEY)).toBeNull();
    expect(onTheme).not.toHaveBeenCalled();

    await choose("rave");
    await choose("system");
    expect(theme.getAttribute("aria-label")).toBe("Theme: System");
    expect(localStorage.getItem(PRINT_THEME_KEY)).toBeNull();
    expect(onTheme).toHaveBeenCalledExactlyOnceWith("system");
    expect(localStorage.getItem("burrata.guest.theme")).toBe(hostTools ? null : "system");
  } finally {
    await unmount(instance);
    removeDropdowns();
    clientRects.mockRestore();
    target.remove();
    window.innerWidth = previousWidth;
  }
});

it("offers Section colors only where the theme has them", async () => {
  for (const [preset, offered] of [[undefined, true], ["okabe-ito", true], ["rave", false], ["monochrome-dark", false]] as const) {
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(AppearanceSettings, { target, props: { theme: "dark", hostTools: true, onTheme: () => {}, printTheme: { ...DEFAULT_PRINT_THEME, preset }, onPrintTheme: () => {}, onSectionColors: () => {} } });
    await tick();
    expect(Boolean(target.querySelector("#appearance-section-colors")), String(preset)).toBe(offered);
    unmount(instance);
    target.remove();
  }
});
