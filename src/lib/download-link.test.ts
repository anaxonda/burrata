// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { linkedPhase, locateRecording, preferredDestination, rememberDestination, downloadLink, type LinkedOperation } from "./download-link.svelte";
import type { Track } from "./types";
import { call } from "./api";
vi.mock("./api", () => ({ call: vi.fn() }));

const song = { provider: "jellyfin", title: "Song", artist: "Artist", durationSeconds: 202 } as Track;
const operation: LinkedOperation = { operationId: "1", name: "Song", state: "completed", counts: { requested: 1, completed: 1 },
  tracks: [{ recording: song, job: { state: "completed", progress: 100 }, importDone: true, importStatus: "available" }] };

describe("local download server", () => {
  it("remembers the chooser independently of remote mode", () => {
    const values = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (key: string) => values.get(key), setItem: (key: string, value: string) => values.set(key, value) });
    localStorage.setItem("burrata.downloadDestination", "server");
    expect(preferredDestination()).toBe("device");
    rememberDestination("server");
    expect(preferredDestination()).toBe("server");
    rememberDestination("device");
    expect(localStorage.getItem("burrata.downloadDestination")).toBe("server");
    vi.unstubAllGlobals();
  });
  it("requires a unique Jellyfin recording without conflicting identifiers", () => {
    expect(locateRecording(song, [song])).toBe(song);
    expect(locateRecording(song, [song, song])).toBeUndefined();
    expect(locateRecording(song, [{...song, version:"Live"}])).toBeUndefined();
    expect(locateRecording({...song, isrc:"US-AAA-10-00001"}, [{...song, isrc:"USAAA1000002"}])).toBeUndefined();
    expect(locateRecording({...song, recordingId:"one"}, [{...song, title:"Different", provenance:{recordingId:"one"}}])).toBeTruthy();
  });
  it("keeps a scan pending until every track is located", () => {
    expect(linkedPhase(operation, 0)).toBe("importing");
    expect(linkedPhase({...operation, state:"downloading"}, 0)).toBe("downloading");
    expect(linkedPhase(operation, 1)).toBe("available");
    expect(linkedPhase({...operation, tracks:[{recording:song,importStatus:"failed"}]}, 0)).toBe("failed");
  });
  it("follows the paired link without changing transport and forgets matches on unlink", async () => {
    vi.mocked(call).mockResolvedValueOnce({items:[operation]}).mockResolvedValueOnce({}).mockResolvedValueOnce({tracks:[song],total:1});
    downloadLink.set({paired:true,enabled:false,name:"Home"});
    await vi.waitFor(() => expect(downloadLink.match({...song,provider:"catalog"})).toEqual(song));
    expect(call).toHaveBeenCalledWith("refresh_jellyfin");
    downloadLink.set({paired:false,enabled:false});
    expect(downloadLink.located.size).toBe(0);
  });
});
