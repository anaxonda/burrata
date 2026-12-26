// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { modalDialog } from "./modal-dialog";
import { handleHostBack, hasOpenLayer, installBackStack, installPageHistory, pageStep, pushLayer, resetBackStackForTests, syncPage } from "./back-stack";
import { ownsHash } from "./route-hash";

const settle = () => new Promise<void>(resolve => setTimeout(resolve, 40));

/** A tiny stand-in for the app: a page list with a cursor, mirrored into the session history like App.svelte does. */
function makeApp() {
  const pages = ["#/"]; let at = 0;
  const travel = vi.fn((delta: number) => { at += delta; });
  const openAddress = vi.fn();
  const show = () => syncPage(at, pages[at]!);
  return {
    pages, travel, openAddress,
    get at() { return at; },
    install() { installPageHistory({ depth: () => at, travel, openAddress, ownsHash, snapshot: () => ({ depth: at, hash: pages[at]! }) }); show(); },
    open(hash: string) { pages.length = at + 1; pages.push(hash); at += 1; show(); },
    show,
  };
}

describe("page history", () => {
  beforeEach(() => { resetBackStackForTests(); history.replaceState(null, "", "/"); });
  afterEach(() => resetBackStackForTests());

  it("each page change is one entry with its address; Back and Forward travel the stacks", async () => {
    const app = makeApp(); app.install();
    app.open("#/artist/mb/1"); app.open("#/playlist/p1");
    expect(location.hash).toBe("#/playlist/p1");
    history.back(); await settle();
    expect(app.travel).toHaveBeenLastCalledWith(-1);
    expect(location.hash).toBe("#/artist/mb/1");
    history.forward(); await settle();
    expect(app.travel).toHaveBeenLastCalledWith(1);
    expect(location.hash).toBe("#/playlist/p1");
    history.go(-2); await settle();
    expect(app.travel).toHaveBeenLastCalledWith(-2);
    expect(app.at).toBe(0);
  });

  it("the same page updating its address (filter, sort, scroll) does not add an entry", async () => {
    const app = makeApp(); app.install();
    app.open("#/library/albums");
    const before = history.length;
    app.pages[app.at] = "#/library/albums"; app.show(); app.show();
    expect(history.length).toBe(before);
  });

  it("opening a new page after going back drops the forward entries", async () => {
    const app = makeApp(); app.install();
    app.open("#/a/b/1"); app.open("#/a/b/2");
    history.back(); await settle();
    app.open("#/history");
    history.forward(); await settle();
    expect(app.travel).toHaveBeenCalledTimes(1);
    expect(app.at).toBe(2);
    expect(location.hash).toBe("#/history");
  });

  it("a sheet closes first on Back, without moving a page; Forward does not reopen it", async () => {
    const app = makeApp(); app.install();
    app.open("#/artist/mb/1");
    installBackStack({ canGoBack: () => false, goBack: vi.fn() });
    const close = vi.fn();
    pushLayer(close);
    history.back(); await settle();
    expect(close).toHaveBeenCalledTimes(1);
    expect(app.travel).not.toHaveBeenCalled();
    history.forward(); await settle(); // the ghost entry of the closed sheet bounces back
    expect(app.at).toBe(1);
    expect(location.hash).toBe("#/artist/mb/1");
    history.back(); await settle();
    expect(app.travel).toHaveBeenCalledWith(-1);
  });

  it("the visible arrows and the side buttons move the app themselves and the history follows silently", async () => {
    const app = makeApp(); app.install();
    app.open("#/history"); app.open("#/radio");
    expect(pageStep(-1)).toBe(true); app.travel(-1); app.show(); await settle();
    expect(app.travel).toHaveBeenCalledTimes(1); // only our own call: the traversal did not ask the app to move again
    expect(location.hash).toBe("#/history");
    expect(pageStep(1)).toBe(true); app.travel(1); app.show(); await settle();
    expect(location.hash).toBe("#/radio");
    history.back(); await settle();
    expect(app.at).toBe(1); // a later browser Back still moves exactly one page
  });

  it("a menu that opened a page and closed afterwards blocks neither Alt+Left nor Alt+Right", async () => {
    const app = makeApp(); app.install();
    const goBack = vi.fn();
    installBackStack({ canGoBack: () => true, goBack });
    const close = vi.fn();
    const release = pushLayer(close);
    app.open("#/artist/mb/1"); // chosen in the menu: this page's entry lies above the menu's
    release();
    await settle();
    expect(hasOpenLayer()).toBe(false);
    expect(handleHostBack()).toBe(true);
    expect(close).not.toHaveBeenCalled();
    expect(goBack).toHaveBeenCalledTimes(1);
    // A sheet opened on that page still closes first.
    const sheet = vi.fn();
    pushLayer(sheet);
    expect(hasOpenLayer()).toBe(true);
    expect(handleHostBack()).toBe(true);
    expect(sheet).toHaveBeenCalledTimes(1);
    expect(goBack).toHaveBeenCalledTimes(1);
  });

  it("pageStep refuses while a sheet is open", () => {
    const app = makeApp(); app.install(); app.open("#/history");
    installBackStack({ canGoBack: () => false, goBack: vi.fn() });
    pushLayer(() => {});
    expect(pageStep(-1)).toBe(false);
  });

  it("an entry from before a reload is shown through its address and adopted", async () => {
    let app = makeApp(); app.install();
    app.open("#/playlist/old"); app.open("#/history");
    // Reload: a new session id; the entry under the cursor is restored from its address by the app.
    resetBackStackForTests();
    app = makeApp(); app.install();
    history.back(); await settle();
    expect(app.openAddress).toHaveBeenCalledWith("#/playlist/old");
    expect(app.travel).not.toHaveBeenCalled();
  });

  it("never writes over guest, kiosk or party addresses", async () => {
    history.replaceState(null, "", "/#guest");
    const app = makeApp(); app.install();
    app.open("#/artist/mb/1");
    expect(location.hash).toBe("#guest");
    app.pages[app.at] = "#/history"; app.show();
    expect(location.hash).toBe("#guest");
    history.replaceState(null, "", "/#party=ABCD");
    app.show();
    expect(location.hash).toBe("#party=ABCD");
  });

  it("stacks replaced wholesale (tab switch) start a new run of entries instead of drifting", async () => {
    const app = makeApp(); app.install();
    app.open("#/a/b/1"); app.open("#/a/b/2"); app.open("#/a/b/3");
    // Another tab's stacks: depth jumps from 3 to 0.
    syncPage(0, "#/search");
    history.back(); await settle();
    expect(app.openAddress).toHaveBeenCalled();
  });

  it("wide layout: an open Dialog closes on Back without moving the page; Forward does not reopen it", async () => {
    const app = makeApp(); app.install();
    app.open("#/artist/mb/1"); // no installBackStack: the wide layout has no phone sentinel
    const dialog = document.createElement("dialog"); document.body.append(dialog);
    const onCancel = vi.fn(() => action.destroy());
    const action = modalDialog(dialog, onCancel);
    expect(dialog.hasAttribute("open")).toBe(true);
    history.back(); await settle();
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(dialog.hasAttribute("open")).toBe(false);
    expect(app.travel).not.toHaveBeenCalled();
    expect(app.at).toBe(1);
    expect(location.hash).toBe("#/artist/mb/1");
    history.forward(); await settle();
    expect(dialog.hasAttribute("open")).toBe(false);
    expect(app.at).toBe(1);
    expect(location.hash).toBe("#/artist/mb/1");
  });

  it("the host or Alt+Left back closes the dialog first, then a later back moves the page", async () => {
    const app = makeApp(); app.install();
    app.open("#/history");
    const dialog = document.createElement("dialog"); document.body.append(dialog);
    const action = modalDialog(dialog, () => action.destroy());
    expect(handleHostBack()).toBe(true); await settle();
    expect(dialog.hasAttribute("open")).toBe(false);
    expect(app.at).toBe(1);
    expect(handleHostBack()).toBe(false); // no layer, no phone page handler: the caller steps the page
  });
});
