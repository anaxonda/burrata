// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Use the same client signals as the compiled component.
import { get, set, state } from "svelte/internal/client";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AppearanceSettings from "./AppearanceSettings.svelte";
import { installNativeDropdowns } from "./lib/native-dropdown";
import { DEFAULT_PRINT_THEME, loadPrintTheme, PRINT_THEME_KEY, savePrintTheme, type PrintTheme } from "./lib/print-theme";

afterEach(() => localStorage.clear());

function press(target: HTMLElement, key: string): void {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

it.each([true, false])("keeps Print controls local and restores keyboard focus on reset (host tools %s)", async hostTools => {
  const target = document.createElement("div");
  target.className = "app-shell";
  document.body.append(target);
  const removeDropdowns = installNativeDropdowns(document.body);
  const preference = state(loadPrintTheme());
  const onTheme = vi.fn();
  const instance = mount(AppearanceSettings, {
    target,
    props: {
      theme: "dark",
      hostTools,
      onTheme,
      get printTheme() { return get(preference); },
      onPrintTheme(value: PrintTheme) {
        set(preference, value);
        savePrintTheme(value);
      },
    },
  });
  try {
    const toggle = target.querySelector<HTMLInputElement>("#appearance-print-theme")!;
    const select = (name: string) => target.querySelector<HTMLSelectElement>(`select[aria-label="${name}"]`);
    expect(toggle.checked).toBe(false);
    expect(select("Print palette")).toBeNull();

    toggle.click();
    await tick();
    const palette = select("Print palette")!;
    palette.focus();
    press(palette, "ArrowDown");
    press(palette, "ArrowDown");
    press(palette, "Enter");
    await tick();

    const corners = select("Button corners")!;
    corners.focus();
    press(corners, "ArrowDown");
    press(corners, "End");
    press(corners, "Enter");
    await tick();
    expect(loadPrintTheme()).toEqual({ enabled: true, palette: "rose", corners: "round" });

    toggle.click();
    await tick();
    expect(select("Print palette")).toBeNull();
    expect(loadPrintTheme()).toEqual({ enabled: false, palette: "rose", corners: "round" });
    toggle.click();
    await tick();
    expect(select("Print palette")?.value).toBe("rose");
    expect(select("Button corners")?.value).toBe("round");

    const reset = target.querySelector<HTMLButtonElement>('button[aria-label="Reset print theme"]')!;
    reset.focus();
    reset.click();
    await tick();
    expect(document.activeElement).toBe(toggle);
    expect(toggle.checked).toBe(false);
    expect(select("Print palette")).toBeNull();
    expect(loadPrintTheme()).toEqual(DEFAULT_PRINT_THEME);
    expect(localStorage.getItem(PRINT_THEME_KEY)).toBeNull();
    expect(onTheme).not.toHaveBeenCalled();
  } finally {
    await unmount(instance);
    removeDropdowns();
    target.remove();
  }
});
