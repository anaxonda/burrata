export type RestoreJobProgress = {
  jobId?: string;
  state: "queued" | "running" | "complete" | "failed" | "canceled";
  phase?: string;
  message?: string;
};

// Keep only a lookup key in the WebView. The result lives in the restored
// database, so a rollback can never produce a success notice.
const pendingRestore = "burrata.pending-restore-job.v1";

export async function showRestoreResult(
  lookup: (jobId: string) => Promise<RestoreJobProgress>,
  show: (message: string) => void,
) {
  try {
    const id = localStorage.getItem(pendingRestore);
    if (!id) return;
    const result = await lookup(id);
    if (result.jobId !== id || localStorage.getItem(pendingRestore) !== id) return;
    if (result.state === "complete" && result.message) show(result.message);
    if (["complete", "failed", "canceled"].includes(result.state)) localStorage.removeItem(pendingRestore);
  } catch { /* Storage or the host may be temporarily unavailable. */ }
}

/** Wait until a restore worker finishes before telling the UI it is safe to restart. */
export async function startRestoreAndWaitForCompletion(
  start: () => Promise<{ jobId: string }>,
  waitForJob: (jobId: string, report: (progress: RestoreJobProgress) => void) => Promise<unknown>,
  report: (progress: RestoreJobProgress) => void,
): Promise<{ jobId: string; restartRequired: true }> {
  const { jobId } = await start();
  try { localStorage.setItem(pendingRestore, jobId); } catch { /* Storage may be disabled. */ }
  report({ jobId, state: "running", phase: "Preparing restore", message: "Preparing restore before restart." });
  await waitForJob(jobId, report);
  return { jobId, restartRequired: true };
}
