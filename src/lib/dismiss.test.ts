// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const layers: Array<() => void> = [];
const released = vi.fn();
vi.mock("./back-stack", () => ({ pushLayer: (close: () => void) => { layers.push(close); return released; } }));
import { closeOnChoice, dismissable, dismissDetails, dismissWhile, escapeLayer } from "./dismiss";
import { closeWhenHidden, openModal, topModal } from "./modal-stack";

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
  it("swallows the click of a press however long it is held, and no later one", () => {
    vi.useFakeTimers();
    document.body.innerHTML = '<div id="menu"></div><button id="under"></button>';
    const under = document.querySelector<HTMLElement>("#under")!, clicked = vi.fn();
    under.addEventListener("click", clicked);
    const dismissing = () => { const menu = dismissable(document.querySelector<HTMLElement>("#menu")!, { onDismiss: () => menu.destroy() }); press(under); };
    const release = (type: string) => under.dispatchEvent(new Event(type, { bubbles: true }));
    dismissing(); vi.advanceTimersByTime(3000); release("pointerup"); under.click();
    expect(clicked).not.toHaveBeenCalled();
    under.click();
    expect(clicked).toHaveBeenCalledTimes(1);
    // A drag or scroll ends without a click: the next one works.
    dismissing(); release("pointercancel"); vi.advanceTimersByTime(700); under.click();
    expect(clicked).toHaveBeenCalledTimes(2);
    // So does the keyboard, also when the release was never seen.
    dismissing(); under.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); under.click();
    expect(clicked).toHaveBeenCalledTimes(3);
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
  it("closes one level per Escape: the innermost surface, else the newest", () => {
    document.body.innerHTML = '<details id="inner"><summary>i</summary>text</details>';
    const sheet = document.createElement("div");
    const inner = document.querySelector<HTMLDetailsElement>("#inner")!;
    document.body.append(sheet); sheet.append(inner);
    const closeSheet = vi.fn(), closeOther = vi.fn(), page = vi.fn();
    window.addEventListener("keydown", page);
    // The menu inside is registered before the sheet around it, as Svelte mounts them.
    const a = dismissDetails(inner), b = escapeLayer(() => sheet, closeSheet);
    inner.open = true;
    const escape = () => (inner.querySelector("summary") as HTMLElement).dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    escape();
    expect(inner.open).toBe(false);
    expect(closeSheet).not.toHaveBeenCalled();
    escape();
    expect(closeSheet).toHaveBeenCalledTimes(1);
    const c = escapeLayer(() => null, closeOther);
    escape();
    expect(closeOther).toHaveBeenCalledTimes(1);
    expect(closeSheet).toHaveBeenCalledTimes(1);
    c(); b();
    expect(page).not.toHaveBeenCalled();
    escape();
    expect(page).toHaveBeenCalledTimes(1);
    a.destroy(); window.removeEventListener("keydown", page);
  });
  it("closes one level per outside press, by the same rule", () => {
    document.body.innerHTML = '<div id="menu"><button>in</button><div id="list"></div><div id="own"></div></div><div id="other"></div><button id="under"></button>';
    const at = (id: string) => document.querySelector<HTMLElement>(id)!;
    const open = new Set(["menu", "list", "other"]); const closed: string[] = [];
    const add = (id: string) => dismissable(at("#" + id), { active: () => open.has(id), onDismiss: () => { open.delete(id); closed.push(id); } });
    // Registered in another order than they lie in each other.
    const all = [add("other"), add("list"), add("menu")];
    cleanup = () => all.forEach(one => one.destroy());
    press(at("#under")); press(at("#under")); press(at("#under"));
    expect(closed).toEqual(["list", "menu", "other"]);
    // Inside the menu, only the list in it is outside the press.
    closed.length = 0; open.add("menu").add("list");
    press(at("#menu button"));
    expect(closed).toEqual(["list"]);
    // A surface with its own outside handling: inside a menu it goes first, elsewhere it does not hold the menu open.
    closed.length = 0;
    const inner = escapeLayer(() => at("#own"), () => {});
    press(at("#under")); expect(closed).toEqual([]);
    inner();
    const elsewhere = escapeLayer(() => at("#other"), () => {});
    press(at("#under")); expect(closed).toEqual(["menu"]);
    elsewhere();
  });
  it("leaves a surface behind an open dialog alone", () => {
    document.body.innerHTML = '<div id="behind"></div><dialog open><button>in</button></dialog>';
    const close = vi.fn();
    const release = escapeLayer(() => document.querySelector("#behind"), close);
    document.querySelector("dialog button")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(close).not.toHaveBeenCalled();
    release();
  });
  it("keeps Escape inside the modal dialog on top when the focus is on the body", () => {
    document.body.innerHTML = '<div id="behind"></div><dialog id="first"></dialog><dialog id="second"><div id="inside"></div></dialog>';
    const [first, second] = [...document.querySelectorAll("dialog")];
    const behind = vi.fn(), inside = vi.fn();
    openModal(second!); openModal(first!);
    const releases = [escapeLayer(() => document.querySelector("#inside"), inside), escapeLayer(() => document.querySelector("#behind"), behind)];
    const escape = () => document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    // Opened last, although it stands first in the document.
    expect(topModal()).toBe(first);
    expect(escape()).toBe(true); // Not handled here: the browser itself closes the dialog on top.
    expect(inside).not.toHaveBeenCalled(); expect(behind).not.toHaveBeenCalled();
    first!.removeAttribute("open");
    expect(topModal()).toBe(second);
    escape();
    expect(inside).toHaveBeenCalledTimes(1); expect(behind).not.toHaveBeenCalled();
    second!.remove();
    expect(topModal()).toBeNull();
    releases[0]!(); escape();
    expect(behind).toHaveBeenCalledTimes(1);
    releases[1]!();
  });
  it("closes a modal dialog that was on screen and got hidden with its surroundings", () => {
    let changed = () => {};
    vi.stubGlobal("ResizeObserver", class { constructor(run: () => void) { changed = run; } observe() {} disconnect() {} });
    const dialog = document.createElement("dialog"); document.body.append(dialog); openModal(dialog);
    const shown = vi.spyOn(dialog, "getClientRects").mockReturnValue([] as unknown as DOMRectList), close = vi.fn();
    const release = closeWhenHidden(dialog, close);
    changed(); expect(close).not.toHaveBeenCalled(); // Not on screen yet.
    shown.mockReturnValue([{}] as unknown as DOMRectList); changed(); expect(close).not.toHaveBeenCalled();
    shown.mockReturnValue([] as unknown as DOMRectList); changed(); expect(close).toHaveBeenCalledTimes(1);
    release(); dialog.remove(); vi.unstubAllGlobals();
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
  it("every modal dialog opens through openModal", () => {
    const callers = files.filter(([, source]) => /\.showModal\(/.test(source)).map(([name]) => name);
    expect(callers).toEqual([]);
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
