// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { mockAndroidPort } from "./mock-android-port";
import { HttpTransport } from "./http-transport";
import { CannotSaveFileError, saveTextFile } from "./save-text-file";

const rendered = async () => Response.json({ structuredContent: { result: { fileName: "playlist.m3u8", text: "#EXTM3U" } } });
const exportPlaylist = (transport: HttpTransport) => transport.call("export_portable_playlist", { collectionId: "c1", options: { purpose: "share" } });
const exportLyrics = (transport: HttpTransport) => transport.call("export_current_track_lyrics_text", { text: "la la", sourceHash: "h" });

describe("saving a text file in the Android app", () => {
  afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });

  it("asks the shell and reports the chosen name only once it answers", async () => {
    const postMessage = vi.fn();
    const port = { postMessage, onmessage: (_: { data: string }) => {} };
    vi.stubGlobal("BurrataAndroid", port);
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click");
    let done: unknown = "pending";
    const pending = exportPlaylist(new HttpTransport({ fetch: rendered })).then(value => { done = value; });
    await vi.waitFor(() => expect(postMessage).toHaveBeenCalled());
    const { id, method, args } = JSON.parse(postMessage.mock.calls[0][0]);
    expect([method, args]).toEqual(["saveTextFile", ["playlist.m3u8", "#EXTM3U"]]);
    expect(done).toBe("pending");
    port.onmessage({ data: JSON.stringify({ id, result: { label: "My list.m3u8" } }) });
    await pending;
    expect(done).toBe("My list.m3u8");
    expect(click).not.toHaveBeenCalled();
  });

  it("reports a cancelled dialog like the desktop does", async () => {
    vi.stubGlobal("BurrataAndroid", mockAndroidPort({ saveTextFile: () => ({}) }));
    const transport = new HttpTransport({ fetch: rendered });
    expect(await exportPlaylist(transport)).toBeNull();
    expect(await exportLyrics(transport)).toEqual({ cancelled: true });
  });

  it("passes on the shell's error", async () => {
    vi.stubGlobal("BurrataAndroid", mockAndroidPort({ saveTextFile: () => ({ error: "The file could not be saved" }) }));
    await expect(exportPlaylist(new HttpTransport({ fetch: rendered }))).rejects.toThrow("The file could not be saved");
  });

  it("does not claim success when the shell lacks the call, refuses the page, or has no bridge", async () => {
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click");
    for (const error of ["unavailable", "refused", "not-ready"]) {
      vi.stubGlobal("BurrataAndroid", mockAndroidPort({ saveTextFile: () => ({ error }) }));
      await expect(saveTextFile("a.txt", "a")).rejects.toBeInstanceOf(CannotSaveFileError);
    }
    vi.unstubAllGlobals();
    vi.stubGlobal("__BURRATA_NATIVE_OUTPUT__", true);
    await expect(exportLyrics(new HttpTransport({ fetch: rendered }))).rejects.toThrow("This version of the app cannot save the file.");
    const save = vi.fn(() => ({}));
    vi.stubGlobal("BurrataAndroid", mockAndroidPort({ saveTextFile: save }));
    vi.stubGlobal("location", { protocol: "https:" });
    await expect(saveTextFile("a.txt", "a")).rejects.toBeInstanceOf(CannotSaveFileError);
    expect(save).not.toHaveBeenCalled();
    expect(click).not.toHaveBeenCalled();
  });

  it("fails when the shell never answers", async () => {
    vi.stubGlobal("BurrataAndroid", { postMessage() {} });
    await expect(saveTextFile("a.txt", "a", "text/plain", 1)).rejects.toThrow("did not answer");
  });

  it("awaits the download hook and returns its result", async () => {
    const transport = new HttpTransport({ fetch: rendered, download: async () => null });
    expect(await exportPlaylist(transport)).toBeNull();
    await expect(exportPlaylist(new HttpTransport({ fetch: rendered, download: async () => { throw new Error("disk full"); } }))).rejects.toThrow("disk full");
  });
});
