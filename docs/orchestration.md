# Orchestrating Burrata development

This document lets any agent take over the **orchestrator** role: planning work, directing implementing agents, reviewing their changes, guarding releases, and reporting to the user. Read it together with [`docs/ci-builds.md`](ci-builds.md) and the [current plan](nov-todo-plan.md#current-state-2026-12-01).

## 1. Roles

| Role | Who | Does |
|---|---|---|
| **User** | the project owner | Sets priorities, approves pushes and merges where required, uses the installed app daily. |
| **Orchestrator** | Claude (or whoever takes over) | Writes specs and briefs, assigns work, reviews every change before it is pushed, keeps agents busy, runs live checks on the installed app, reports concisely to the user. Does not normally implement app code. |
| **Implementing agents** | Codex CLI (`gpt-6.2-sol`, reasoning `low`) and agy (Antigravity CLI, Gemini 4 Hydrogen) | Implement against specs, write review requests, push only after approval, fix CI. |
| **Verification helpers** | short-lived Sonnet subagents | Read-only investigations and live checks of the installed app. Use Sonnet for testing and verification; reserve stronger models for code changes. |

## 2. Agents, panes and worktrees

Agents run in tmux, each in its **own git worktree and branch**. Never let two agents work in the same worktree.

| Agent | tmux | Worktree | Launch |
|---|---|---|---|
| Codex (main) | pane in session `main` | `~/projects/burrata-codex` | `codex -m gpt-6.2-sol -c model_reasoning_effort=low` |
| Codex 2..N | windows `codex2`, `codex3`, ... in session `main` | `~/projects/burrata-codexN` | same command, `cd` into the worktree first |
| agy | its own pane | `~/projects/burrata-nav` | Antigravity CLI |

Find panes with `tmux list-panes -a -F '#{pane_id} #{window_name} #{pane_current_path}'`.

**Creating a worktree for a new agent:**
```bash
git worktree add -b <branch> ~/projects/burrata-<name> origin/<base-branch>
ln -sfn ~/projects/burrata/src-tauri/resources ~/projects/burrata-<name>/src-tauri/resources   # generated resources needed by cargo check
```
Disk on the development host is nearly full; a source-only worktree is ~180 MB. Never build in a worktree with its own `target/`; local checks share one target dir (see §6).

**Talking to agents** (`tmux send-keys -t <pane> "<message>"` then `Enter`):
- **Codex:** messages queue while it works. A pending question shows `? 1 question … shift+← to answer`. Send `S-Left` to open it, then select the option and press `Enter`. Give each agent a `/goal <one paragraph>` so it stays on task.
- **agy:** messages typed mid-turn are queued; press `M-m` (alt+m) after `Enter` to deliver now. It shows **permission prompts** (`Requesting permission … Run this command?` with options 1–4) and **question pickers** (`Question 1/1 … enter Select`). Answer permission prompts with **option 1 ("Yes, run command") only. Never choose "always allow" or "persist to settings.json". agy must never hold global permissions.**
- Prefix orchestrator messages with `Claude:` (or your name) so agents know the source.

## 3. Work protocol

1. **Spec.** For high-stakes or complex work (matching and identity, playback acceptance, migrations and data moves, file operations, release) the orchestrator writes a **binding spec** in `docs/specs/`. Routine items can be specified in the brief.
2. **Brief.** Give the agent a brief file covering: task, worktree and branch, owned files, rules, gates, and what to do when quota runs low. Then set a `/goal`. Working briefs and review files live in `.cache/` (git-ignored).
3. **Review request.** The agent commits locally and writes `.cache/<agent>-<topic>-review-request-<date>.md` with the commit, the summary, the checks run and the fixtures.
4. **Review.** The orchestrator reads the diff (`git -C <worktree> show <sha>`). For data moves and matching, read the code itself, not just the summary. Reply in `.cache/claude-<topic>-review-<date>.md`: **Approved**, **Approved with required change**, or **Hold**. Then tell the agent.
5. **Push and gate.** After approval, the agent pushes **once**. Exactly one CI trigger per SHA (push *or* dispatch, not both; use a `[skip ci]` commit followed by a dispatch when you need a different coverage tier). The agent watches every run it starts **to completion** and reports failures immediately.
6. **Fix loop.** A red run produces a fix review request. Pure test-fixture or one-line compile fixes may be approved quickly, but they are still reviewed.

**Review standards:**
- Every finding is resolved. Don't wave through "minor" issues.
- Ask for a fixture for each behaviour the spec names, and for each regression found.
- For matching changes: run `scripts/check_playback_matching.py`, which must show **0 changed corpus cells** unless each change is justified. Prove that cross-provider order, local-first, user-chosen source and recorded-acquisition-first are unchanged.
- For file operations: never overwrite, verify by hash, commit to the DB before removing an original, journal for crash recovery, keep undo.
- For startup: nothing new on the pre-interactive path. Defer it, run it in the background in batches, make it resumable, and cap its time.
- For UI: no raw provider or HTTP errors shown to users, no distracting "possible match" noise, and existing behaviour preserved unless the user asked for the change.

## 4. Keeping agents busy

- **Agents must never sit idle waiting on CI.** They watch runs in the background and move to the next independent item. They block only when the next step depends on the result. This is also in `docs/ci-builds.md`.
- Run watchdog monitors on every agent. A watchdog detects permission prompts, question pickers, quota messages, idle for more than 2 minutes, stalls (pane unchanged for 15 minutes) and new review-request files. When an agent is idle, give it its next task straight away.
- Keep a queued backlog in each brief so independent work is always available.

## 5. Parallel agents and quota

- **Several agents may run at once** under these rules:
  - **Isolation:** each agent has its own worktree and branch, and its own `.cache/<agent>-*` files.
  - **Ownership:** hotspot files have one owner at a time, written into the briefs: `App.svelte` shell, `automation.rs`, matching and playback files (`recording_match.rs`, `playback_sources.rs`, `playback_match.rs`), artist and link files, `.github/` and `scripts/`, storage migrations. Shared registration files (`lib.rs`, `build.rs`, `capabilities/main.json`, schema tables) get **additive lines only**.
  - **Merging:** the orchestrator merges branches in order through an integration branch, `integration-N`.
  - **The user's app:** only one agent at a time may touch the user's running app.
- **Quota:**
  - agy has a 5-hour limit and a weekly limit.
  - Codex has a weekly limit; its `/status` display has been wrong before, so trust the user's statement.
  - Confirm availability with a tiny real request, not the status display.
  - When one agent runs out, another takes over its **critical-path** work at a checkpoint: the outgoing agent commits WIP (or the orchestrator has the incoming agent commit it), writes a handoff note, and the incoming agent reads the brief and the review history.
  - When the quota returns, hand the work back at a natural checkpoint, never mid-edit. Retarget the idle agent's goal so it doesn't auto-resume into the other agent's files.

## 6. Builds, CI and local checks

See [`docs/ci-builds.md`](ci-builds.md). In summary:
- Heavy builds and full suites run on GitHub CI. Ordinary branch pushes run Linux Checks (native tests, frontend tests, the direct-compat check and the matching preflight as parallel jobs). Use `full_matrix=true` before merging to main and before a release.
- **Before every Rust push request:** run `scripts/burrata-dev check --worktree <path>`, a capped `cargo check --tests` (~2 min, 5 GB peak, `-j1`, serialized by a flock, one shared target dir). Exit 1 means compile errors; exit 3 means insufficient resources, so fall back to a CI `test_filter` dispatch.
- `scripts/burrata-dev` also dispatches CI against an exact SHA, summarizes failures, and downloads artifacts.
- `release.yml` with `linux_only=true`, no tag, and `source_ref` set to the SHA builds the installable Linux AppImage for live checks.
- **Fast loop for agents:** run every cargo/npm build or test through `scripts/dev/heavy` (machine-wide two-slot limit, shared sccache, mold, lowest priority) and run `scripts/dev/prepush-check` (or `--quick` mid-work) before asking for a push. It catches stale test defaults, Unix-only test APIs and CI dependency gaps that otherwise cost a CI round. Use `scripts/dev/bottleneck-report` at milestones. Details: "Fast development loop" in `docs/ci-builds.md`.
- **Never** change `[profile.release]` or `RUSTFLAGS` to make a build fit.

## 7. Approvals and the user's standing decisions

- **Pushes:** every push needs a review. Merging to `main` needs the user's approval; the user approved merging green integration branches after a full matrix. Fast-forward `main` only after a green full matrix plus a green `release.yml` Linux build.
- **Release:** the user decided the next **public release happens only after the whole active plan is complete**, engineering items included (server-backed work is held and excluded). The release plus updating the local install are **pre-approved** at that point.
- **Pre-approved:** applying F3 "organize downloads", provided the preview, undo and safety rules hold.
- **Held:** server-backed work (headless server library, server downloads, Lidarr server integration). The Lidarr *metadata API* work is active.
- **Dropped:** the nightly golden corpus, the pre-release channel and feature flags.
- **Artist linking:** fast, silent merges, with no distracting "possible match" UI. Default rules are in `docs/specs/artist-auto-link.md` §5, with user-tunable presets.
- **Order (2026-12-01):** the crate split starts once all in-flight *Rust* branches are merged (a Rust freeze); frontend work continues in parallel.

## 8. Live checks on the installed app

The user's signed-in Burrata instance may be used for testing, under these rules:
- **Never interrupt playback.** If `playback_state` says playing, stop and report.
- Record the volume, queue, index and position first. Set the volume to 0 before any test play. Afterwards, restore the queue (re-play the original IDs in order, pause, seek), the volume, and the diagnostics setting. Report exactly what was restored.
- **Installing a new build:**
  1. make sure the app isn't running (or is idle and paused);
  2. back up the profile DBs (`burrata.sqlite*`, `playback-history.sqlite*`) with checksums into `.cache/local-upgrade-<sha>-backup/`;
  3. keep the previous AppImage beside the new one for rollback;
  4. launch with a normal OOM score. **Never use a positive `OOMScoreAdjust`, never kill the user's apps, restart gracefully only.**
- Use the automation bridge (MCP `burrata` tools) for checks. Prefer the compact or summary responses.
- Don't change the user's library, playlists or settings. If a change is unavoidable, restore it and report.

## 9. Privacy and safety

- Never print secrets or keys. You may read an env file, but must never print it.
- Never copy sessions, cookies or tokens. Keep secrets out of receipts and logs.
- Never read the private `app.log` or raw PCM.
- Keep the user's identity and personal details out of commits, docs, logs and external requests.
- Put evidence in `.cache/evidence`, not `/tmp` (which is RAM-backed and small).
- **Disk is nearly full. Keep `/home` free space at 4 GB or more.** Local checks skip below 3 GB, and builds stop at 2 GB. When space runs low, **clear it proactively without asking**, in this order:
  1. stale build outputs in the shared `src-tauri/target/`: built binaries (`debug/burrata`, `debug/burrata-heldout-matching`, `debug/corpus`), `debug/resources`, `tmp/*`, and any `release/` output. Keep `debug/deps` and `debug/build`, which are the warm check cache. Delete them only as a last resort, because that forces a cold rebuild;
  2. package and build caches: `npm cache clean --force`, `~/.cache/go-build`, and stray per-worktree `target/` dirs;
  3. finished or old project working files in `.cache/`: old release and candidate folders, extracted AppImage payloads, downloaded CI artifacts (installers you can re-download), temp snapshot worktrees (`.cache/codex-check-*`), old test or probe folders;
  4. worktrees whose branches have merged: `git worktree remove`.

  **Ask first** before deleting **user data or evidence:** profile backups (`.cache/local-upgrade-*-backup`, keeping at least the newest), qualification evidence that a release still depends on, `~/.codex/sessions`, or anything outside the project and build caches. Never delete files an agent is using right now: check for running `cargo`/`rustc` processes and their `TMPDIR` first.

## 10. Where things are

| What | Where |
|---|---|
| Current plan and status | [`docs/nov-todo-plan.md`](nov-todo-plan.md#current-state-2026-12-01) |
| User request addenda 1–11 | [`docs/plans/user-request-addenda.md`](plans/user-request-addenda.md) |
| Control surfaces plan (A–F) | [`docs/plans/control-surfaces.md`](plans/control-surfaces.md) |
| Crate split analysis | [`docs/plans/crate-split-analysis.md`](plans/crate-split-analysis.md) |
| Binding specs | [`docs/specs/`](specs/) |
| CI, builds and the local check | [`docs/ci-builds.md`](ci-builds.md) |
| Working briefs and reviews (ephemeral) | `.cache/claude-*`, `.cache/<agent>-*` (git-ignored) |

## 11. Reporting to the user

- Keep it short: what changed, what's blocked, and what you need from them. Use tables for status.
- Say plainly when something failed and why, and how it's being fixed.
- Ask only for real decisions, and give a recommendation.
