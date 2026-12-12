# API, MCP and CLI improvements

Gaps found while working. Format: `- [area] problem -> proposed fix (found by, date)`.

- [download operations] After a restart an interrupted job shows as a `failed` track; the cause was only visible in `job.state`. Now `tracks[].interrupted` and `counts.interrupted` are exposed (done). Still open: a first-class `interrupted` track state so clients need not read the job (claude-sonnet, 2026-12-11)
- [diagnostics] No way to see in-flight acquisition or operation workers, so "is anything still running after shutdown" is inferred from slskd poll counts -> add an admin diagnostic (active job ids with state and worker count) to `get_status` (claude-sonnet, 2026-12-11)
- [daemon lifecycle] `RunningDaemon::shutdown` returns nothing and now waits for workers with no timeout -> return a summary (jobs interrupted, wait time) and log slow workers (claude-sonnet, 2026-12-11)
- [desktop/embedded] No shared "stop services" entry point; hosts had to remember each shutdown -> added `ServiceCtx::shutdown_workers()` (done); the embedded share host should call it when it hands the store back (claude-sonnet, 2026-12-11)
- [test harness] The server_downloads `restart()` helper retries the data-dir lock for up to 5 s, which hid the ghost-worker bug -> assert the lock is free immediately now that shutdown is deterministic (claude-sonnet, 2026-12-11)
- [lidarr connector] Lidarr paths cannot be mapped back to library assets unless the daemon can read them; an unreadable or unmapped Lidarr folder means originals are kept and reported as "N of M confirmed" -> add `get_lidarr_import_status` per job with per-file confirmation and a `path_map` self-test (claude-sonnet, 2026-12-11)
- [post-download hook] `PostDownloadOutcome` has no partial state (`Available` carries a message) -> add `ImportStatus::Partial` with kept/confirmed counts (claude-sonnet, 2026-12-11)
- [slskd] Staged files carry a sidecar `source.<ext>.receipt` binding them to a batch; there is no tool to list or discard retained staged transfers of failed jobs -> expose staged-transfer size and a discard action on failed jobs (claude-sonnet, 2026-12-11)
