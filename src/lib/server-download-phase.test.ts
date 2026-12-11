import { describe, expect, it } from "vitest";
import { isActivePhase, jobPhase, operationPhase, PHASE_LABELS } from "./server-download-phase";

describe("download phases on the server", () => {
  it("follows the job through queued, downloading and downloaded", () => {
    expect(jobPhase("queued")).toBe("queued");
    expect(jobPhase("waiting_for_peer")).toBe("queued");
    for (const state of ["downloading", "validating", "tagging", "publishing"]) expect(jobPhase(state)).toBe("downloading");
    expect(jobPhase("completed")).toBe("downloaded");
    expect(jobPhase("failed")).toBe("failed");
    expect(jobPhase("interrupted")).toBe("failed");
    expect(jobPhase("cancelled")).toBe("cancelled");
  });

  it("shows the import status only once the download has finished", () => {
    expect(jobPhase("completed", { status: "importing" })).toBe("importing");
    expect(jobPhase("completed", { status: "available" })).toBe("available");
    expect(jobPhase("completed", { status: "failed", message: "x" })).toBe("failed");
    // Nothing is set up to import: the server says so, and the download is simply downloaded.
    expect(jobPhase("completed", { status: "skipped" })).toBe("downloaded");
    expect(jobPhase("downloading", { status: "importing" })).toBe("downloading");
    expect(jobPhase("completed", { status: "downloading" })).toBe("downloaded");
  });

  it("derives an operation's phase from its state and its jobs' import reports", () => {
    expect(operationPhase({ state: "matching" }, [])).toBe("matching");
    expect(operationPhase({ state: "downloading" }, [{ status: "importing" }])).toBe("downloading");
    expect(operationPhase({ state: "completed" }, [])).toBe("downloaded");
    expect(operationPhase({ state: "completed" }, [{ status: "importing" }])).toBe("importing");
    expect(operationPhase({ state: "completed" }, [{ status: "available" }])).toBe("available");
    expect(operationPhase({ state: "completed" }, [{ status: "available" }, { status: "failed" }])).toBe("failed");
    expect(operationPhase({ state: "partial" }, [{ status: "available" }])).toBe("partial");
    expect(operationPhase({ state: "failed" }, [])).toBe("failed");
    expect(operationPhase({ state: "cancelled" }, [])).toBe("cancelled");
  });

  it("labels every phase and counts only the running ones as active", () => {
    for (const phase of Object.keys(PHASE_LABELS) as (keyof typeof PHASE_LABELS)[]) expect(PHASE_LABELS[phase]).toBeTruthy();
    expect(PHASE_LABELS.available).toBe("Available in Jellyfin");
    expect(["matching", "queued", "downloading", "importing"].every((p) => isActivePhase(p as never))).toBe(true);
    expect(["downloaded", "available", "failed", "partial", "cancelled"].some((p) => isActivePhase(p as never))).toBe(false);
  });
});
