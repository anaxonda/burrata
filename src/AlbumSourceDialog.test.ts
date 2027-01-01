// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import AlbumSourceDialog from "./AlbumSourceDialog.svelte";
import type { AlbumLinkReview, AlbumSourceRow } from "./lib/album-source";
import { webDevice } from "./lib/web-device.svelte";

const playlist: AlbumSourceRow = { kind: "playlist", id: "PLabcdefghijkl", title: "green lp", owner: "someone", sure: false, matched: 6, songVideo: "A3" };
const video: AlbumSourceRow = { kind: "video", id: "abcdefghijk", title: "Green (full album)", owner: "someone", sure: true, matched: 8 };
const found = (...sources: AlbumSourceRow[]) => ({ title: "Green", artist: "x", songs: 8, sources });
const reviewed: AlbumLinkReview = {
  id: "PLfixtureReview", reviewId: "fixture-review", title: "Fixture playlist", owner: "Fixture uploader",
  album: "Green", artist: "x", eligibleCount: 1, total: 2,
  songs: [
    { index: 1, title: "First song", videoTitle: "Fixture first video", position: 3, usable: true, reason: null },
    { index: 2, title: "Second song", videoTitle: "Fixture alternate", position: 4, usable: false, reason: "Different version" },
  ],
};
let destroy: (() => void) | undefined;
beforeEach(() => { Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.setAttribute("open", ""); } }); });
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 12; i++) await Promise.resolve(); await tick(); }
function render(answer: (name: string, args: Record<string, unknown>) => unknown, failed = false, spotifyAlbumId?: string) {
  const call = vi.fn(async (name: string, args: Record<string, unknown> = {}) => answer(name, args)), onChosen = vi.fn(), onClose = vi.fn();
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(AlbumSourceDialog, { target, props: { request: { trackId: "song", failed, spotifyAlbumId }, call, onChosen, onClose } as never });
  destroy = () => unmount(instance);
  return { target, call, onChosen, onClose };
}
const button = (root: HTMLElement, name: string) => [...root.querySelectorAll<HTMLButtonElement>("button")].find(node => (node.getAttribute("aria-label") ?? node.textContent?.trim()) === name)!;
function enterPlaylist(target: HTMLElement, value: string) {
  const input = target.querySelector<HTMLInputElement>(".linked-playlist input")!;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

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

  it("reviews usable and unsupported songs, then links without starting playback", async () => {
    const linked = { id: reviewed.id, eligibleCount: reviewed.eligibleCount, total: reviewed.total };
    const { target, call, onChosen, onClose } = render((name, args) => {
      if (name !== "find_album_sources") return { ok: true, linked };
      if (args.linkedOnly) return { linked: null };
      if (args.playlistUrl) return { review: reviewed, linked: null };
      return found(playlist);
    }, true);
    await settle();
    enterPlaylist(target, "https://music.youtube.com/playlist?list=PLfixtureReview&si=ignored");
    await settle();
    expect(call.mock.calls.some(([, args]) => args?.playlistUrl)).toBe(false);
    button(target, "Review playlist").click();
    await settle();
    expect(call).toHaveBeenCalledWith("find_album_sources", { trackId: "song", playlistUrl: "https://www.youtube.com/playlist?list=PLfixtureReview" });
    expect(target.textContent).toContain("Fixture playlist · Fixture uploader");
    expect(target.textContent).toContain("1 of 2 tracks matched");
    expect(target.textContent).toContain("Playlist position 3 · Fixture first video");
    expect(target.textContent).toContain("Second song");
    expect(target.textContent).toContain("Different version");
    expect(call.mock.calls.some(([name]) => name === "set_album_source")).toBe(false);
    button(target, "Link playlist").click();
    await settle();
    expect(call.mock.lastCall).toEqual(["set_album_source", { trackId: "song", id: reviewed.id, decision: "link", reviewId: reviewed.reviewId }]);
    expect(target.textContent).toContain("Linked playlist · 1 of 2 tracks");
    expect(onChosen).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("can unlink an existing playlist after automatic lookup fails", async () => {
    const { target, call } = render((name, args) => {
      if (name === "set_album_source") return { ok: true, linked: null };
      if (args.linkedOnly) return { linked: { id: reviewed.id, eligibleCount: 1, total: 2 } };
      throw new Error("Automatic lookup failed.");
    });
    await settle();
    expect(target.textContent).toContain("Automatic lookup failed.");
    expect(target.textContent).toContain("Linked playlist");
    button(target, "Unlink playlist").click();
    await settle();
    expect(call.mock.lastCall).toEqual(["set_album_source", { trackId: "song", id: reviewed.id, decision: "unlink" }]);
    expect(target.textContent).toContain("Playlist unlinked");
  });

  it("ignores an in-flight review when the URL changes and lets a review be discarded", async () => {
    let resolvePreview!: (result: unknown) => void;
    const { target, call } = render((name, args) => {
      if (args.linkedOnly) return { linked: null };
      if (args.playlistUrl === reviewed.id) return new Promise(resolve => { resolvePreview = resolve; });
      if (args.playlistUrl) return { review: { ...reviewed, reviewId: null, eligibleCount: 0 }, linked: null };
      if (name === "find_album_sources") return found();
      throw new Error("Unexpected write");
    });
    await settle();
    enterPlaylist(target, reviewed.id); await settle();
    button(target, "Review playlist").click(); await settle();
    enterPlaylist(target, "PLfixtureSecond"); await settle();
    resolvePreview({ review: reviewed, linked: null }); await settle();
    expect(target.querySelector(".playlist-review")).toBeNull();
    button(target, "Review playlist").click(); await settle();
    expect(button(target, "Link playlist").disabled).toBe(true);
    button(target, "Cancel review").click(); await settle();
    expect(target.querySelector(".playlist-review")).toBeNull();
    expect(call.mock.calls.some(([name]) => name === "set_album_source")).toBe(false);
  });

  it("requires a fresh review after the server rejects a confirmation", async () => {
    const { target, call } = render((name, args) => {
      if (name === "set_album_source") throw new Error("The review expired.");
      if (args.linkedOnly) return { linked: null };
      if (args.playlistUrl) return { review: reviewed, linked: null };
      return found();
    });
    await settle();
    enterPlaylist(target, reviewed.id); await settle();
    button(target, "Review playlist").click(); await settle();
    button(target, "Link playlist").click(); await settle();
    expect(target.textContent).toContain("Review the playlist again before saving.");
    expect(target.querySelector(".playlist-review")).toBeNull();
    expect(button(target, "Review playlist").disabled).toBe(false);
    expect(call.mock.calls.filter(([name]) => name === "set_album_source")).toHaveLength(1);
  });

  it("checks, previews, links and unlinks only for the requested Spotify edition", async () => {
    const spotifyAlbumId = "A".repeat(22);
    const { target, call, onChosen } = render((name, args) => {
      if (args.linkedOnly) return { linked: null };
      if (args.playlistUrl) return { review: reviewed, linked: null };
      if (name === "set_album_source") return { ok: true, linked: args.decision === "link" ? reviewed : null };
      throw new Error("Automatic album search must not run for this edition");
    }, false, spotifyAlbumId);
    await settle();
    expect(call).toHaveBeenCalledExactlyOnceWith("find_album_sources", { trackId: "song", spotifyAlbumId, linkedOnly: true });
    expect(target.querySelector(".sources")).toBeNull();
    enterPlaylist(target, reviewed.id);
    await settle();
    button(target, "Review playlist").click();
    await settle();
    expect(call).toHaveBeenLastCalledWith("find_album_sources", { trackId: "song", spotifyAlbumId, playlistUrl: reviewed.id });
    button(target, "Link playlist").click();
    await settle();
    expect(call).toHaveBeenLastCalledWith("set_album_source", { trackId: "song", spotifyAlbumId, id: reviewed.id, decision: "link", reviewId: reviewed.reviewId });
    button(target, "Unlink playlist").click();
    await settle();
    expect(call).toHaveBeenLastCalledWith("set_album_source", { trackId: "song", spotifyAlbumId, id: reviewed.id, decision: "unlink" });
    expect(onChosen).not.toHaveBeenCalled();
  });

  it("offers retry for a failed edition status and withholds linking on an older host", async () => {
    const spotifyAlbumId = "A".repeat(22);
    let attempts = 0;
    const { target, call } = render(() => {
      if (++attempts === 1) throw new Error("Could not check Spotify");
      throw new Error("Unknown album source field");
    }, false, spotifyAlbumId);
    await settle();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Reopen the album or try again");
    expect(target.querySelector(".linked-playlist")).toBeNull();
    button(target, "Retry").click();
    await settle();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Update Burrata on the host");
    expect(target.querySelector(".linked-playlist")).toBeNull();
    expect(call.mock.calls).toEqual(Array.from({ length: 2 }, () =>
      ["find_album_sources", { trackId: "song", spotifyAlbumId, linkedOnly: true }]));
  });

  it("does not show or query owner album sources for a guest", async () => {
    webDevice.active = { guest: true, http: {} as never };
    try {
      const { target, call } = render(() => found());
      await settle();
      expect(target.querySelector(".linked-playlist")).toBeNull();
      expect(call).not.toHaveBeenCalled();
    } finally { webDevice.active = null; }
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
