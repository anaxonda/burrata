// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const layers: Array<() => void> = [];
const released = vi.fn();
vi.mock("./back-stack", () => ({ pushLayer: (close: () => void) => { layers.push(close); return released; } }));
import { closeOnChoice, dismissable, dismissDetails, dismissWhile } from "./dismiss";

let cleanup: (() => void) | undefined;
beforeEach(() => { layers.length = 0; released.mockClear(); });
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.useRealTimers(); });
const press = (el: Element) => el.dispatchEvent(new Event("pointerdown", { bubbles: true }));

describe("shared dismiss behaviour", () => {
  it("closes on outside pointerdown, swallows the following click, and ignores inside presses", () => {
    document.body.innerHTML = '<div id="menu"><button>in</button></div><button id="under">under</button>';
    const onDismiss = vi.fn(); const underClick = vi.fn();
    document.querySelector("#under")!.addEventListener("click", underClick);
    cleanup = dismissable(document.querySelector<HTMLElement>("#menu")!, { onDismiss }).destroy;
    press(document.querySelector("#menu button")!);
    expect(onDismiss).not.toHaveBeenCalled();
    press(document.querySelector("#under")!);
    expect(onDismiss).toHaveBeenCalledTimes(1);
    document.querySelector<HTMLElement>("#under")!.click();
    expect(underClick).not.toHaveBeenCalled();
    document.querySelector<HTMLElement>("#under")!.click();
    expect(underClick).toHaveBeenCalledTimes(1);
  });
  it("closes on Escape without reaching a parent handler, and on Back", () => {
    document.body.innerHTML = '<div id="menu"><button>in</button></div>';
    const onDismiss = vi.fn(); const parent = vi.fn();
    window.addEventListener("keydown", parent);
    cleanup = dismissable(document.querySelector<HTMLElement>("#menu")!, { onDismiss }).destroy;
    document.querySelector("button")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(onDismiss).toHaveBeenCalledTimes(1);
    expect(parent).not.toHaveBeenCalled();
    window.removeEventListener("keydown", parent);
    expect(layers).toHaveLength(1);
    layers[0]!();
    expect(onDismiss).toHaveBeenCalledTimes(2);
  });
  it("closes on page scroll only when asked", () => {
    document.body.innerHTML = '<div id="menu"></div><div id="page"></div>';
    const quiet = vi.fn(), loud = vi.fn();
    const a = dismissable(document.querySelector<HTMLElement>("#menu")!, { onDismiss: quiet });
    const b = dismissable(document.querySelector<HTMLElement>("#menu")!, { onDismiss: loud, scroll: true });
    cleanup = () => { a.destroy(); b.destroy(); };
    document.querySelector("#page")!.dispatchEvent(new Event("scroll"));
    expect(quiet).not.toHaveBeenCalled();
    expect(loud).toHaveBeenCalledTimes(1);
  });
  it("details menus register a Back layer only while open", () => {
    document.body.innerHTML = '<details><summary>o</summary><button>c</button></details>';
    const menu = document.querySelector("details")!;
    cleanup = dismissDetails(menu).destroy;
    expect(layers).toHaveLength(0);
    menu.open = true; menu.dispatchEvent(new Event("toggle"));
    expect(layers).toHaveLength(1);
    layers[0]!();
    expect(menu.open).toBe(false);
  });
  it("dismissWhile follows its open flag", () => {
    document.body.innerHTML = '<div id="m"></div><i id="o"></i>';
    const onDismiss = vi.fn();
    const action = dismissWhile(document.querySelector<HTMLElement>("#m")!, { open: false, onDismiss });
    cleanup = action.destroy;
    press(document.querySelector("#o")!);
    expect(onDismiss).not.toHaveBeenCalled();
    action.update({ open: true, onDismiss });
    press(document.querySelector("#o")!);
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });
});

describe("every menu, popover and dropdown in the UI uses the shared dismiss helper", () => {
  const sources = import.meta.glob("../*.svelte", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
  const files = Object.entries(sources).map(([path, text]) => [path.replace("../", ""), text] as const);
  const modalDialogSource = (import.meta.glob("./modal-dialog.ts", { query: "?raw", import: "default", eager: true }) as Record<string, string>)["./modal-dialog.ts"]!;
  // Disclosure sections ("More options", settings groups) are not menus; menus are details that carry a menu/dropdown/popover class
  // or a dropdown-trigger summary.
  const isMenuDetails = (tag: string, rest: string) =>
    /class="[^"]*(menu|dropdown|popover|info-popover)[^"]*"/.test(tag) || /^\s*<summary[^>]*dropdown-trigger/.test(rest);
  it("every menu-like <details> uses dismissDetails (or the shared helper)", () => {
    const offenders: string[] = [];
    for (const [name, text] of files) {
      for (const match of text.matchAll(/<details\b([^>]*)>(\s*<summary[^>]*>)?/g)) {
        const tag = match[1] ?? "";
        if (!isMenuDetails(tag, match[2] ?? "")) continue;
        if (!/use:dismissDetails|use:dismissWhile/.test(tag)) {
          // Allowed: wired through dismissDetails()/dismissable() in script (CompactAlbumCard).
          if (/dismissDetails\(|dismissable\(/.test(text)) continue;
          offenders.push(`${name}: <details${tag.slice(0, 80)}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });
  it("modal action menus and sheets register the Back layer", () => {
    expect(files.find(([name]) => name === "ActionMenu.svelte")![1]).toContain("pushLayer");
    expect(modalDialogSource).toContain("pushLayer");
  });
  it("the playbar overflow renders through the shared ActionSheet (its dismissal)", () => {
    expect(files.find(([name]) => name === "PlayerOverflowMenu.svelte")![1]).toContain("ActionSheet");
  });
  it("hand-rolled popovers use dismissable()", () => {
    for (const name of ["NoteMark.svelte", "InfoPopover.svelte", "StationInfo.svelte", "DevicesAndSharing.svelte"]) {
      expect(files.find(([n]) => n === name)![1], name).toMatch(/dismissable\(|dismissDetails|dismissWhile/);
    }
  });
});

describe("closeOnChoice", () => {
  it("closes the menu when an entry is chosen, and only then", () => {
    document.body.innerHTML = `<details open><summary>Menu</summary><div><p>Heading</p><button><span>Entry</span></button></div></details>`;
    const details = document.querySelector("details")!;
    const action = closeOnChoice(document.querySelector("div")!);
    document.querySelector("p")!.click();
    expect(details.open).toBe(true);
    document.querySelector("span")!.click();
    expect(details.open).toBe(false);
    expect(document.activeElement).toBe(document.querySelector("summary"));
    action.destroy();
  });
});
