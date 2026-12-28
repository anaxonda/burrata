// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import AlbumSourceDialog from "./AlbumSourceDialog.svelte";
import type { AlbumSourceRow } from "./lib/album-source";

const playlist: AlbumSourceRow = { kind: "playlist", id: "PLabcdefghijkl", title: "green lp", owner: "someone", sure: false, matched: 6, songVideo: "A3" };
const video: AlbumSourceRow = { kind: "video", id: "abcdefghijk", title: "Green (full album)", owner: "someone", sure: true, matched: 8 };
const found = (...sources: AlbumSourceRow[]) => ({ title: "Green", artist: "x", songs: 8, sources });
let destroy: (() => void) | undefined;
beforeEach(() => { Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.setAttribute("open", ""); } }); });
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 12; i++) await Promise.resolve(); await tick(); }
function render(answer: (name: string, args: Record<string, unknown>) => unknown, failed = false) {
  const call = vi.fn(async (name: string, args: Record<string, unknown> = {}) => answer(name, args)), onChosen = vi.fn(), onClose = vi.fn();
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(AlbumSourceDialog, { target, props: { request: { trackId: "song", failed }, call, onChosen, onClose } as never });
  destroy = () => unmount(instance);
  return { target, call, onChosen, onClose };
}
const button = (root: HTMLElement, name: string) => [...root.querySelectorAll<HTMLButtonElement>("button")].find(node => (node.getAttribute("aria-label") ?? node.textContent?.trim()) === name)!;

describe("AlbumSourceDialog", () => {
  it("lists sources, says which are unsure, and takes a choice back", async () => {
    const { target, call, onChosen } = render(name => name === "find_album_sources" ? found(playlist, video) : { ok: true });
    await settle();
    expect(target.textContent).toContain("6 of 8 songs · please check");
    button(target, "Use Green (full album)").click(); await settle();
    expect(call.mock.lastCall).toEqual(["set_album_source", { trackId: "song", id: "abcdefghijk", decision: "choose" }]);
    expect(target.textContent).toContain("In use");
    expect(onChosen).not.toHaveBeenCalled();
    button(target, "Undo").click(); await settle();
    expect(call.mock.lastCall![1]).toMatchObject({ decision: "clear", id: "abcdefghijk" });
    expect(target.textContent).not.toContain("In use");
  });
  it("plays the failed song after a choice and shows a failure", async () => {
    let fail = true;
    const { target, onChosen, onClose } = render(name => {
      if (name === "find_album_sources") return found(playlist);
      if (fail) throw new Error("This source is no longer offered.");
      return { ok: true };
    }, true);
    await settle();
    expect(target.textContent).toContain("this song: A3");
    button(target, "Use green lp").click(); await settle();
    expect(target.querySelector("[role=alert]")?.textContent).toContain("no longer offered");
    expect(onChosen).not.toHaveBeenCalled();
    fail = false;
    button(target, "Use green lp").click(); await settle();
    expect(onChosen).toHaveBeenCalledWith("song");
    expect(onClose).toHaveBeenCalled();
  });
  it("says when nothing was found", async () => {
    const { target } = render(() => found());
    await settle();
    expect(target.textContent).toContain("No playlist or video of this album was found.");
  });
  // jsdom does not lay out, but it does apply the real rules of the phone sheet and of this list.
  it("keeps the row text readable beside its actions on a phone sheet", async () => {
    const own = /<style>([^]*)<\/style>/.exec(readFileSync("src/AlbumSourceDialog.svelte", "utf8"))![1].replace(/:global\(([^)]*)\)/g, "$1");
    const sheet = readFileSync("src/phone-layout.css", "utf8").split("\n").filter((line: string) => line.includes(".phone-actions button,")).join("\n");
    expect(sheet).toContain("width: 100%");
    const style = document.createElement("style"); style.textContent = `${sheet}\n${own}`; document.body.append(style);
    const { target } = render(() => ({ ...found(playlist, video), used: playlist.id, chosen: playlist.id }));
    await settle();
    target.className = "app-shell phone"; target.querySelector("dialog")!.classList.add("phone-actions");
    const rows = [...target.querySelectorAll<HTMLElement>(".sources li")];
    expect(rows).toHaveLength(2);
    for (const row of rows) {
      const [text, actions] = [...row.children] as HTMLElement[];
      expect(row.children).toHaveLength(2);
      expect(getComputedStyle(row).flexWrap).toBe("wrap");
      expect(getComputedStyle(text).minWidth).toBe("min(176px, 100%)");
      expect(getComputedStyle(actions).flexGrow).toBe("0");
      expect(getComputedStyle(actions.querySelector("button")!).width).toBe("auto");
    }
  });
});
