// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe, it, expect, vi } from "vitest";
// @ts-expect-error Svelte internal runtime
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/api", () => ({ call: vi.fn() }));
import { call } from "./lib/api";
import { downloadLink } from "./lib/download-link.svelte";
import LinkedDownloads from "./LinkedDownloads.svelte";

const track = (importPartial: number | null, importDone = false) => ({
  recording: { title: "A", artist: "B" }, job: { state: "completed", progress: 100 },
  importStatus: importPartial === null ? "available" : "failed", importDone, importPartial,
});
const album = (tracks: unknown[], completed: number) => ({
  operationId: "op-1", name: "In New York", state: "completed", counts: { requested: 10, completed }, tracks,
});

async function show(op: unknown) {
  vi.mocked(call).mockReset();
  vi.mocked(call).mockResolvedValue({ items: [op] });
  downloadLink.profile = { paired: true, enabled: false, name: "junco" };
  downloadLink.operations = [op] as never;
  const target = document.createElement("div");
  document.body.append(target);
  const component = mount(LinkedDownloads, { target, props: {} });
  await tick();
  return { target, done: () => unmount(component) };
}

describe("LinkedDownloads incomplete albums", () => {
  it("offers to import the recognized tracks and only submits on the choice", async () => {
    const { target, done } = await show(album([track(8), track(8)], 8));
    expect(target.textContent).toContain("8 of 10 ready");
    expect(vi.mocked(call).mock.calls.some(c => JSON.stringify(c).includes("importRecognized"))).toBe(false);
    const button = [...target.querySelectorAll("button")].find(b => b.textContent === "Import these 8")!;
    button.click();
    await tick();
    expect(call).toHaveBeenCalledWith("remote_download", { action: "resolve", args: { operationId: "op-1", action: "importRecognized" } });
    done();
  });
  it("ends with how many tracks were imported", async () => {
    const { target, done } = await show(album([track(null, true), track(null, true)], 8));
    expect(target.textContent).toContain("8 of 10 imported");
    expect(target.textContent).not.toContain("Import these");
    done();
  });
});


it("shows the server's Jellyfin verification without a local Jellyfin connection", async () => {
  const op = { ...album([{ ...track(null, true), jellyfin: "verified" }], 1), counts: { requested: 1, completed: 1 } };
  const { target, done } = await show(op);
  expect(target.textContent).toContain("Available in Jellyfin");
  done();
});

it("explains an invalid server download folder without exposing server details", async () => {
  const op = {
    ...album([{ ...track(null), state: "failed", reasonCode: "invalidDirectory" }], 0),
    state: "failed",
  };
  const { target, done } = await show(op);
  expect(target.textContent).toContain("The server download folder is configured incorrectly.");
  expect(target.textContent).toContain("check the download settings.");
  expect(target.textContent).not.toContain("Expected an absolute directory");
  done();
});
