// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
const mocks = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("./lib/api", () => ({ call: mocks.call }));
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { importBackupSettings } from "./lib/backup-settings-import";
import RestoreWorkReview from "./RestoreWorkReview.svelte";

const pausedPolicy = {
  revision: "before",
  reviewRequired: true,
  snapshotId: "snapshot-test",
  reviewedAt: null,
  warning: null,
  measureOnlineSongs: "played",
  categories: [
    { kind: "metadata_retag_analysis", paused: true, pendingCount: 3, writesAudioTags: true, queriesProviders: false },
    { kind: "asset_autotag", paused: true, pendingCount: 2, writesAudioTags: true, queriesProviders: true },
    { kind: "background_source_preparation", paused: true, pendingCount: 1, writesAudioTags: false, queriesProviders: true },
    { kind: "background_stream_media_analysis", paused: true, pendingCount: 0, writesAudioTags: false, queriesProviders: true },
  ],
};

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.clearAllMocks(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }

describe("RestoreWorkReview", () => {
  it("shows pending categories and persists only explicit reviewed choices", async () => {
    const call = mocks.call.mockImplementation(async (command: string) => {
      if (command === "get_restore_work_policy") return pausedPolicy;
      if (command === "review_restored_automatic_work") return {
        ...pausedPolicy,
        reviewRequired: false,
        reviewedAt: "2026-10-25T12:00:00Z",
        categories: pausedPolicy.categories.map((category, index) => ({ ...category, paused: index !== 0 && index !== 3 })),
      };
      throw new Error(`Unexpected command ${command}`);
    });
    const onReviewed = vi.fn();
    const instance = mount(RestoreWorkReview, { target: document.body, props: { onReviewed } });
    destroy = () => unmount(instance);
    await settle();

    expect(document.body.textContent).toContain("3 pending");
    expect(document.body.textContent).toContain("2 pending");
    expect(document.body.textContent).toContain("1 pending");
    expect(document.body.textContent).toContain("On playback");
    expect(document.body.textContent).not.toContain("whole album");
    expect(document.body.textContent).toContain("does not save audio or change library metadata");
    expect(call).toHaveBeenCalledTimes(1);
    expect(call).toHaveBeenCalledWith("get_restore_work_policy", { panel: true });
    expect(onReviewed).toHaveBeenCalledWith(pausedPolicy);

    const checkboxes = [...document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
    expect(checkboxes.every((checkbox) => !checkbox.checked)).toBe(true);
    checkboxes[0].click();
    checkboxes[3].click();
    await settle();
    expect(call).toHaveBeenCalledTimes(1);

    document.querySelector<HTMLButtonElement>("button")!.click();
    await settle();
    expect(call).toHaveBeenNthCalledWith(2, "review_restored_automatic_work", {
      resume: {
        revision: "before",
        metadataRetagAnalysis: true,
        assetAutotag: false,
        backgroundSourcePreparation: false,
        backgroundStreamMediaAnalysis: true,
        playlistEnrichment: false,
      },
    });
    expect(document.body.textContent).toContain("Your selected automatic work was resumed");
    expect(onReviewed).toHaveBeenCalledTimes(2);
    expect(onReviewed.mock.calls[1][0].reviewRequired).toBe(false);
    expect(onReviewed.mock.calls[1][0].categories.find((category: { kind: string }) => category.kind === "background_stream_media_analysis").paused).toBe(false);
  });

  it("reloads a mounted review before allowing an imported Always ahead choice", async () => {
    const before = {
      ...pausedPolicy, reviewRequired: false, reviewedAt: "2026-12-29T12:00:00Z",
      categories: pausedPolicy.categories.map(category => ({ ...category, paused: false })),
    };
    const after = { ...pausedPolicy, revision: "after", measureOnlineSongs: "always" };
    mocks.call.mockResolvedValueOnce(before).mockResolvedValueOnce({}).mockResolvedValueOnce(after);
    const instance = mount(RestoreWorkReview, { target: document.body });
    destroy = () => unmount(instance);
    await settle();
    const stream = () => document.querySelectorAll<HTMLInputElement>("input")[3];
    expect(stream().checked).toBe(true);
    expect(document.body.textContent).toContain("On playback");

    await importBackupSettings("preview", { application: false, preferenceKeys: ["loudness.v1"], frontendPreferenceKeys: [] });
    await settle();
    expect(mocks.call).toHaveBeenNthCalledWith(2, "apply_backup_settings", expect.anything());
    expect(mocks.call).toHaveBeenNthCalledWith(3, "get_restore_work_policy", { panel: true });
    expect(stream().checked).toBe(false);
    expect(document.body.textContent).toContain("“Always ahead” lets Burrata download unplayed songs even on mobile data.");
    expect(document.body.textContent).toContain("Mobile data charges may apply.");
    mocks.call.mockResolvedValueOnce(after);
    document.querySelector("button")!.click();
    await settle();
    expect(mocks.call).toHaveBeenLastCalledWith("review_restored_automatic_work", {
      resume: expect.objectContaining({ revision: "after", backgroundStreamMediaAnalysis: false }),
    });
  });

  it("shows a stale save error with the new policy and clears old selections", async () => {
    const message = "Automatic work settings changed. Review your choices again.";
    mocks.call.mockResolvedValueOnce(pausedPolicy)
      .mockRejectedValueOnce(new Error(message))
      .mockResolvedValueOnce({ ...pausedPolicy, revision: "new", measureOnlineSongs: "always" });
    const instance = mount(RestoreWorkReview, { target: document.body });
    destroy = () => unmount(instance);
    await settle();
    document.querySelectorAll("input")[3].click();
    await settle();
    document.querySelector("button")!.click();
    await settle();
    expect(document.querySelector('[role="alert"]')?.textContent).toBe(message);
    expect(document.querySelectorAll("input")[3].checked).toBe(false);
    expect(document.body.textContent).toContain("Mobile data charges may apply.");
    expect(document.body.textContent).not.toContain("was resumed");
  });

  it.each([
    ["always", null, "“Always ahead” lets Burrata download unplayed songs even on mobile data."],
    ["always", "2026-12-29T12:00:00Z", "“Always ahead” lets Burrata download unplayed songs even on mobile data."],
    ["wifi", null, "“Ahead on Wi-Fi” lets Burrata download unplayed songs on unmetered connections."],
    [null, null, "Measuring ahead can download unplayed songs even on mobile data."],
  ])("discloses %s downloads on the checkbox for a settings import (reviewed at %s)", async (measureOnlineSongs, reviewedAt, disclosure) => {
    const policy = {
      ...pausedPolicy, snapshotId: null, reviewRequired: !reviewedAt, reviewedAt,
      measureOnlineSongs,
    };
    mocks.call.mockResolvedValue(policy);
    const instance = mount(RestoreWorkReview, { target: document.body });
    destroy = () => unmount(instance);
    await settle();

    const label = [...document.querySelectorAll("label")].find(row => row.textContent?.includes("Streamed songs and album volume"))!;
    expect(label.textContent).toContain(disclosure);
    expect(label.textContent).toContain("In Album mode this can load the whole album (about 50 MB). Mobile data charges may apply.");
    expect(label.textContent).not.toContain("On playback");
    const checkbox = label.querySelector("input")!;
    expect(checkbox.checked).toBe(false);
    checkbox.click();
    await settle();
    document.querySelector("button")!.click();
    await settle();
    expect(mocks.call).toHaveBeenCalledWith("review_restored_automatic_work", {
      resume: expect.objectContaining({ backgroundStreamMediaAnalysis: true }),
    });
  });

  it("preserves older reviewed choices when the new stream category remains paused", async () => {
    const mixedPolicy = {
      ...pausedPolicy,
      reviewRequired: false,
      reviewedAt: "2026-10-25T12:00:00Z",
      categories: pausedPolicy.categories.map((category) => ({
        ...category,
        paused: category.kind === "asset_autotag" || category.kind === "background_stream_media_analysis",
      })),
    };
    const call = mocks.call.mockImplementation(async (command: string) => {
      if (command === "get_restore_work_policy") return mixedPolicy;
      if (command === "review_restored_automatic_work") return mixedPolicy;
      throw new Error(`Unexpected command ${command}`);
    });
    const instance = mount(RestoreWorkReview, { target: document.body });
    destroy = () => unmount(instance);
    await settle();

    const checkboxes = [...document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
    expect(checkboxes.map((checkbox) => checkbox.checked)).toEqual([true, false, true, false]);
    checkboxes[3].click();
    await settle();
    document.querySelector<HTMLButtonElement>("button")!.click();
    await settle();

    expect(call).toHaveBeenNthCalledWith(2, "review_restored_automatic_work", {
      resume: {
        revision: "before",
        metadataRetagAnalysis: true,
        assetAutotag: false,
        backgroundSourcePreparation: true,
        backgroundStreamMediaAnalysis: true,
        playlistEnrichment: false,
      },
    });
  });
});
