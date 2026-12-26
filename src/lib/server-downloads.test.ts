// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  albumLidarrStanding,
  defaultDestination,
  destinationAvailability,
  downloadAlbumOnServer,
  enqueueOnServer,
  findServerCandidates,
  lidarrBadgeLabel,
  lidarrStanding,
  offersDestinationChoice,
  loadServerName,
  releaseGroupId,
  serverLabel,
  storeDestination,
} from "./server-downloads";
import { DETAIL_REQUEST_LIMIT, jobItem, operationItem, ServerDownloadTracker } from "./server-downloads.svelte";
import { transport } from "./transport";
import { webDevice } from "./web-device.svelte";

const GROUP = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

function connect(callTool: (tool: string, args: Record<string, unknown>) => unknown, guest = false) {
  const http = { callTool: vi.fn(async (tool: string, args: Record<string, unknown> = {}) => callTool(tool, args)), listenServer: vi.fn(async () => () => undefined), setGuestPermissions: vi.fn(), setGuestCollections: vi.fn() };
  webDevice.attach({ otherSession: async () => null } as never, http as never, guest);
  return http;
}

beforeEach(() => {
  const stored = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => stored.set(k, v), removeItem: (k: string) => stored.delete(k), clear: () => stored.clear() });
});
afterEach(() => { webDevice.detach(); vi.unstubAllGlobals(); });

describe("download destination", () => {
  it("is the server in a browser session, nothing for a guest", () => {
    connect(() => ({}));
    expect(destinationAvailability()).toEqual({ server: true, device: false });
    expect(defaultDestination()).toBe("server");
    expect(offersDestinationChoice()).toBe(false);
    webDevice.detach();
    connect(() => ({}), true);
    expect(destinationAvailability()).toEqual({ server: false, device: false });
    expect(defaultDestination()).toBeNull();
  });

  it("offers a choice in the desktop app's remote mode and remembers it per client", () => {
    (window as unknown as { __TAURI__: unknown }).__TAURI__ = { core: { invoke: vi.fn() } };
    connect(() => ({}));
    expect(offersDestinationChoice()).toBe(true);
    expect(defaultDestination()).toBe("server");
    storeDestination("device");
    expect(defaultDestination()).toBe("device");
    delete (window as unknown as { __TAURI__?: unknown }).__TAURI__;
    // A saved device choice does not apply where this client cannot download to a device.
    expect(defaultDestination()).toBe("server");
  });

  it("is the device in the desktop app without a server", () => {
    expect(destinationAvailability()).toEqual({ server: false, device: true });
    expect(defaultDestination()).toBe("device");
  });
});

describe("calls to the server's download tools", () => {
  const track = { id: "local:1", title: "Song", artist: "Band" } as never;

  it("asks for the candidates of a track", async () => {
    const http = connect(() => ({ items: [], recommended: null, autoPick: false }));
    await findServerCandidates("local:1", ["slskd"]);
    expect(http.callTool).toHaveBeenCalledWith("find_download_candidates", { trackId: "local:1", providers: ["slskd"] });
  });

  it("sends the client's pick, or asks for an automatic pick", async () => {
    const http = connect(() => ({ job: { id: "j" } }));
    const candidate = { id: "slskd:x", provider: "slskd" } as never;
    await enqueueOnServer(track, { candidate, formatId: "f1", outputProfile: "mp3" });
    expect(http.callTool).toHaveBeenLastCalledWith("enqueue_download", { trackId: "local:1", destination: "server", candidate, outputProfile: "mp3", formatId: "f1" });
    await enqueueOnServer(track);
    expect(http.callTool).toHaveBeenLastCalledWith("enqueue_download", { trackId: "local:1", destination: "server", auto: true });
  });

  it("dispatches a chosen Soulseek file to the server with that exact candidate", async () => {
    const http = connect(() => ({ job: { id: "j", destination: "server" } }));
    const candidate = { id: "slskd:peer/a.flac", provider: "slskd", source: { kind: "soulseek", username: "peer", filename: "a.flac" } } as never;
    await enqueueOnServer(track, { candidate });
    const [tool, args = {}] = http.callTool.mock.calls[http.callTool.mock.calls.length - 1]!;
    expect(tool).toBe("enqueue_download");
    expect(args).toMatchObject({ trackId: "local:1", destination: "server", candidate });
    expect(args).not.toHaveProperty("auto");
  });

  it("starts an album operation with a fresh operation id", async () => {
    const http = connect(() => ({ operationId: "o", kind: "album", name: "Alb", state: "matching" }));
    await downloadAlbumOnServer([{ id: "a" }, { id: "b" }], { name: "Alb" });
    const [tool, args = {}] = http.callTool.mock.calls[0];
    expect(tool).toBe("download_album");
    expect(args).toMatchObject({ trackIds: ["a", "b"], destination: "server", name: "Alb" });
    expect(String(args.operationId)).toMatch(/^[0-9a-f-]{36}$/);
  });

  it("refuses without a server connection", async () => {
    await expect(enqueueOnServer(track)).rejects.toThrow(/connection to a Burrata server/);
  });
});

describe("Lidarr badges", () => {
  it("tells wanted from present from absent", () => {
    expect(lidarrStanding({ inLidarr: true, wanted: true })).toBe("wanted");
    expect(lidarrStanding({ inLidarr: true, wanted: false })).toBe("inLidarr");
    expect(lidarrStanding({ inLidarr: false })).toBe("absent");
    expect(lidarrStanding(null)).toBe("absent");
    expect(lidarrBadgeLabel("wanted")).toBe("Wanted in Lidarr");
    expect(lidarrBadgeLabel("inLidarr")).toBe("In Lidarr");
    expect(lidarrBadgeLabel("absent")).toBe("");
  });

  it("reads the release group from any provenance field", () => {
    expect(releaseGroupId({ provenance: { musicbrainzReleaseGroupId: GROUP.toUpperCase() } })).toBe(GROUP);
    expect(releaseGroupId({ provenance: { catalog: { releaseGroupId: GROUP } } })).toBe(GROUP);
    expect(releaseGroupId({ provenance: { releaseGroupId: "nope" } })).toBeNull();
    expect(releaseGroupId(null)).toBeNull();
  });

  it("uses the release group when the tracks carry it", async () => {
    const http = connect((tool) => tool === "get_lidarr_status"
      ? { lidarr: { configured: true, reachable: true } }
      : { album: { inLidarr: true, monitored: true, wanted: true } });
    const standing = await albumLidarrStanding("Band", "Album", [{ provenance: { releaseGroupId: GROUP } } as never]);
    expect(standing).toBe("wanted");
    expect(http.callTool).toHaveBeenCalledWith("lidarr_album_status", { releaseGroupId: GROUP });
  });

  it("falls back to the names and needs the same title", async () => {
    connect((tool) => tool === "get_lidarr_status"
      ? { lidarr: { configured: true } }
      : { items: [{ inLidarr: true, wanted: false, title: "Other" }, { inLidarr: true, wanted: false, title: "album" }] });
    expect(await albumLidarrStanding("Band", "Album", [{ provenance: {} } as never])).toBe("inLidarr");
  });

  it("shows nothing when Lidarr is not set up, unreachable or failing", async () => {
    connect(() => ({ lidarr: { configured: false } }));
    expect(await albumLidarrStanding("Band", "Album", [])).toBe("absent");
    webDevice.detach();
    connect(() => { throw new Error("boom"); });
    expect(await albumLidarrStanding("Band", "Album", [])).toBe("absent");
    webDevice.detach();
    expect(await albumLidarrStanding("Band", "Album", [])).toBe("absent");
  });
});

describe("server download items", () => {
  const job = (state: string, extra = {}) => ({ id: "j1", state, progress: 40, createdAt: "2026-12-11T10:00:00Z", error: null, track: { title: "Song", artist: "Band", provenance: {} }, ...extra }) as never;

  it("shows a single track's progress, then 'downloaded' when nothing imports it", () => {
    const reports = new Map();
    expect(jobItem(job("downloading"), reports)).toMatchObject({ kind: "track", phase: "downloading", progress: 40, title: "Song", detail: "Band" });
    expect(jobItem(job("completed"), reports).phase).toBe("downloaded");
    reports.set("j1", { status: "importing" });
    expect(jobItem(job("completed"), reports).phase).toBe("importing");
    reports.set("j1", { status: "available" });
    expect(jobItem(job("completed"), reports).phase).toBe("available");
    reports.set("j1", { status: "failed", message: "Lidarr import failed" });
    expect(jobItem(job("completed"), reports)).toMatchObject({ phase: "failed", message: "Lidarr import failed" });
  });

  it("labels where a download went from the recorded destination only", () => {
    const reports = new Map();
    // No recorded destination: the job is this device's, never "on the server".
    expect(jobItem(job("completed"), reports).where).toBe("This device");
    expect(jobItem(job("completed", { destination: "device" }), reports).where).toBe("This device");
    expect(jobItem(job("completed", { destination: "server" }), reports).where).toBe("On the server");
    expect(jobItem(job("completed", { destination: "server", server: "junco" }), reports).where).toBe("On junco");
    expect(operationItem({ operationId: "o", kind: "album", name: "A", createdAt: "x", state: "completed", counts: {} } as never, reports).where).toBe("This device");
    expect(operationItem({ operationId: "o", kind: "album", name: "A", createdAt: "x", state: "completed", destination: "server", counts: {} } as never, reports).where).toBe("On the server");
  });

  it("flags a completed download whose file is gone", () => {
    expect(jobItem(job("completed", { fileMissing: true }), new Map()).fileMissing).toBe(true);
    expect(jobItem(job("completed"), new Map()).fileMissing).toBe(false);
  });

  it("joins an album's import status through any of its jobs", () => {
    const operation = {
      operationId: "o1", kind: "album", name: "Album", createdAt: "2026-12-11T10:00:00Z", state: "completed",
      counts: { requested: 2, completed: 2 },
      tracks: [{ jobId: "j1", job: { state: "completed", progress: 100 } }, { jobId: "j2", job: { state: "completed", progress: 100 } }],
    } as never;
    expect(operationItem(operation, new Map([["j1", { status: "importing" }]]))).toMatchObject({ kind: "album", phase: "importing", counts: { done: 2, total: 2 } });
    expect(operationItem(operation, new Map([["j1", { status: "available" }]])).phase).toBe("available");
    expect(operationItem(operation, new Map()).phase).toBe("downloaded");
  });

  it("averages the progress of a downloading album", () => {
    const operation = {
      operationId: "o1", kind: "album", name: "Album", createdAt: "x", state: "downloading",
      counts: { requested: 2, completed: 0 },
      tracks: [{ jobId: "j1", job: { state: "downloading", progress: 100 } }, { jobId: "j2", job: { state: "downloading", progress: 0 } }],
    } as never;
    expect(operationItem(operation, new Map())).toMatchObject({ phase: "downloading", progress: 50 });
  });

  it("recovers persisted direct-library import and Jellyfin status after a reload", () => {
    const finished = (tracks: unknown[], extra = {}) => ({
      operationId: "o1", kind: "album", name: "Album", createdAt: "x", state: "completed",
      counts: { requested: tracks.length, completed: tracks.length }, tracks, ...extra,
    }) as never;
    const verified = finished([
      { jobId: "j1", job: { state: "completed", progress: 100 }, importStatus: "available", jellyfin: "verified", importDone: true },
      { jobId: "j2", job: { state: "completed", progress: 100 }, importStatus: "available", jellyfin: "verified", importDone: true },
    ]);
    expect(operationItem(verified, new Map()).phase).toBe("available");
    const unverified = finished([
      { jobId: "j1", job: { state: "completed", progress: 100 }, importStatus: "available", jellyfin: "skipped", importDone: true },
    ]);
    expect(operationItem(unverified, new Map()).phase).toBe("downloaded");

    const failed = finished([
      { jobId: "j1", job: { state: "completed", progress: 100 }, importStatus: "failed", jellyfin: "failed", importDone: false },
    ]);
    expect(operationItem(failed, new Map())).toMatchObject({ phase: "failed" });

    const importing = finished([
      { jobId: "j1", job: { state: "completed", progress: 100 }, importStatus: null, jellyfin: null, importDone: false },
    ]);
    expect(operationItem(importing, new Map()).phase).toBe("importing");
  });

  it("uses a persisted verdict over a stale event and keeps a matching event message", () => {
    const operation = {
      operationId: "o1", kind: "album", name: "Album", createdAt: "x", state: "completed",
      counts: { requested: 1, completed: 1 },
      tracks: [{ jobId: "j1", job: { state: "completed", progress: 100 }, importStatus: "failed", jellyfin: "failed", importDone: false }],
    } as never;
    expect(operationItem(operation, new Map([["j1", { status: "importing" }]])).phase).toBe("failed");
    expect(operationItem(operation, new Map([["j1", { status: "failed", message: "Jellyfin did not index the file" }]])).message)
      .toBe("Jellyfin did not index the file");
  });

  it("recovers a single job's import state from download_jobs after a reload", () => {
    expect(jobItem(job("completed", { import: { status: "imported", jellyfinVerified: true } }), new Map()).phase).toBe("available");
    expect(jobItem(job("completed", { import: { status: "imported", jellyfinVerified: false } }), new Map()).phase).toBe("downloaded");
    expect(jobItem(job("completed", { import: { status: "running" } }), new Map()).phase).toBe("importing");
    expect(jobItem(job("completed", { import: { status: "pending" } }), new Map()).phase).toBe("importing");
    expect(jobItem(job("completed", { import: { status: "failed", message: "Library handoff failed" } }), new Map()))
      .toMatchObject({ phase: "failed", message: "Library handoff failed" });
  });
});

describe("server label", () => {
  it("names a shared desktop and falls back to the server", async () => {
    connect(() => ({ serverName: "Studio PC" }));
    await loadServerName();
    expect(serverLabel()).toBe("On Studio PC");
    connect(() => { throw new Error("down"); });
    await loadServerName();
    expect(serverLabel()).toBe("On the server");
  });
});

describe("download operation refresh", () => {
  it("fetches the detail of a finished operation once while its summary is unchanged", async () => {
    const summaries = [
      { operationId: "o1", kind: "album", name: "A", createdAt: "2026-01-01", state: "completed", counts: { requested: 1, completed: 1 } },
      { operationId: "o2", kind: "album", name: "B", createdAt: "2026-01-02", state: "downloading", counts: { requested: 2, completed: 0 } },
    ];
    const http = connect((tool, args) => {
      if (tool === "download_jobs") return { items: [] };
      if (tool === "list_download_operations") return { items: summaries };
      if (tool === "get_download_operation") return { ...summaries.find((s) => s.operationId === args.operationId), tracks: [] };
      return {};
    });
    const tracker = new ServerDownloadTracker();
    await tracker.refresh();
    await tracker.refresh();
    const details = http.callTool.mock.calls.filter(([tool]) => tool === "get_download_operation").map(([, args]) => (args as { operationId: string }).operationId);
    expect(details.filter((id) => id === "o1")).toHaveLength(1);
    expect(details.filter((id) => id === "o2")).toHaveLength(2);
    expect(tracker.items).toHaveLength(2);
  });
});

describe("download operation refresh after an import verdict", () => {
  it("asks again only for the operation holding that job", async () => {
    const summaries = Array.from({ length: 50 }, (_, i) => ({ operationId: `o${i}`, kind: "album", name: `A${i}`, createdAt: `2026-01-01T00:${String(i).padStart(2, "0")}`, state: "completed", counts: { requested: 1, completed: 1 } }));
    let verdict = "importing";
    let onStatus: (message: { payload: unknown }) => void = () => {};
    const http = connect((tool, args) => {
      if (tool === "download_jobs") return { items: [{ id: "single", state: "completed", createdAt: "2026-01-02", track: { title: "S", artist: "B", provenance: {} } }] };
      if (tool === "list_download_operations") return { items: summaries };
      if (tool === "get_download_operation") {
        const i = Number(String(args.operationId).slice(1));
        return { ...summaries[i], tracks: [{ jobId: `j${i}`, importStatus: i === 7 ? verdict : "available", jellyfin: "verified" }] };
      }
      return {};
    });
    vi.spyOn(transport(), "listen").mockImplementation((async (event: string, handler: (message: { payload: unknown }) => void) => {
      if (event === "server-download-status") onStatus = handler;
      return () => undefined;
    }) as never);
    const tracker = new ServerDownloadTracker();
    const stop = tracker.start();
    try {
      const asked = () => http.callTool.mock.calls.filter(([tool]) => tool === "get_download_operation").length;
      await tracker.refresh();
      expect(asked()).toBe(50);
      expect(tracker.items.find((item) => item.id === "op:o7")!.phase).toBe("importing");
      verdict = "available";
      onStatus({ payload: { jobId: "j7", status: "available" } });
      onStatus({ payload: { jobId: "single", status: "available" } });
      await tracker.refresh();
      expect(asked()).toBe(51);
      expect(tracker.items.find((item) => item.id === "op:o7")!.phase).toBe("available");
      // A job nothing knows about may belong to any operation.
      onStatus({ payload: { jobId: "unknown", status: "available" } });
      await tracker.refresh();
      expect(asked()).toBe(101);
    } finally {
      stop();
      vi.restoreAllMocks();
    }
  });
});

describe("download startup", () => {
  it("asks for at most a few operation details at once, whatever the history", async () => {
    const summaries = Array.from({ length: 250 }, (_, i) => ({ operationId: `o${i}`, kind: "album", name: `A${i}`, createdAt: "2026-01-01", state: i < 50 ? "completed" : "partial", counts: { requested: 1 } }));
    let open = 0, peak = 0;
    const http = connect(async (tool, args) => {
      if (tool === "download_jobs") return { items: [] };
      if (tool === "list_download_operations") return { items: summaries };
      peak = Math.max(peak, ++open);
      await new Promise((resolve) => setTimeout(resolve, 0));
      open--;
      return { ...summaries.find((s) => s.operationId === args.operationId), tracks: [] };
    });
    const tracker = new ServerDownloadTracker();
    await tracker.refresh();
    expect(peak).toBe(DETAIL_REQUEST_LIMIT);
    expect(http.callTool.mock.calls.filter(([tool]) => tool === "get_download_operation")).toHaveLength(250);
    expect(tracker.items.map((item) => item.operationId)).toEqual(summaries.map((s) => s.operationId));
  });
});

describe("the first download list", () => {
  it("shows what is running before any details have loaded, and no unfinished verdicts", async () => {
    const summary = (id: string, state: string) => ({ operationId: id, kind: "album", name: id, createdAt: id, state, counts: { requested: 1 } });
    let release!: () => void;
    const details = new Promise<void>((resolve) => (release = resolve));
    connect(async (tool, args) => {
      if (tool === "download_jobs") return { items: [] };
      if (tool === "list_download_operations") return { items: [summary("running", "downloading"), summary("done", "completed")] };
      await details;
      return summary(args.operationId as string, args.operationId === "done" ? "completed" : "downloading");
    });
    const tracker = new ServerDownloadTracker();
    const loading = tracker.refresh();
    await vi.waitFor(() => expect(tracker.items.map((item) => item.title)).toEqual(["running"]));
    release();
    await loading;
    expect(tracker.items.map((item) => item.title)).toEqual(["running", "done"]);
  });
});

