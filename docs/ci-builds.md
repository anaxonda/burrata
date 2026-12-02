# Building and testing with GitHub CI

Use GitHub Actions for heavy builds. Local runs on the development host are for focused tests and live playback qualification. The development host has limited memory and disk, and a local optimized release build has been OOM-killed. That build peaked at about 7.4 GB resident plus swap and took about 42 minutes.

## What runs where

| Work | Where |
|---|---|
| Optimized release builds and installers | **CI**: `release.yml`, non-publishing `workflow_dispatch` |
| Full native test suite (`cargo test`) and full frontend suite | **CI**: `ci.yml` for code pushes and pull requests, and nightly on main. Locally only for a focused filter, or when CI isn't available |
| Focused unit or regression tests while developing | Local, serialized, within the resource rules below |
| Live playback qualification (private audio sink, PCM receipts, UI checks) | Local, against the **CI-built artifact** |

## Qualifying a branch with a CI build

1. **Commit the reviewed work** on a branch. Never include private evidence, application logs, raw PCM or credentials.
2. **Push the branch.** Get the user's approval first, every time. A push makes the code visible to everyone with repository access.
3. **Start a non-publishing build:**

   ```bash
   branch="$(git branch --show-current)"
   test -n "$branch"
   gh workflow run release.yml --ref "$branch" -f source_ref="$branch" -f linux_only=true
   gh run list --workflow release.yml --limit 1     # note the run ID
   gh run view <run-id> --json headSha --jq .headSha
   gh run watch <run-id>
   ```

   - `--ref` selects the workflow definition. `source_ref` selects the source checkout. Verify that the run's `headSha` equals the pushed branch head before trusting the workflow.
   - `source_ref` must not be combined with `tag`.
   - With `linux_only=true`, only the `linux-x64` target (deb, rpm and AppImage) is built.
   - Leave `tag` empty. A tagged dispatch drafts a release. The weekly main schedule runs the same Linux installer qualification without creating a tag or draft.
4. **Download and verify the artifact:**

   ```bash
   gh run download <run-id> -n burrata-linux-x64-<full-commit-sha> -D .cache/ci-artifacts/<short-sha>
   sha256sum .cache/ci-artifacts/<short-sha>/*
   ```

   Record the commit, the run ID and each file's SHA-256 in the plan. The binary hash is the identity that every live-qualification receipt must carry.
5. **Run live qualification locally** on the downloaded build: the isolated-profile, private-sink harness under `.cache` and `/tmp`, as described in `docs/nov-todo-plan.md`. Don't rebuild locally to test the same commit.
6. **Full tests:** rely on the `ci.yml` run for the same commit. Record its run ID and result alongside the build.

## CI coverage and triggers

- Ordinary branch code pushes run Linux Checks. Main and release branch code pushes, code pull requests, and tag pushes run Linux, macOS, Windows, and Linux bundles. The nightly schedule runs that full coverage on main regardless of path changes. Integration branch pushes (`codex/integration-*`) use Linux Checks. Before tagging, run `ci.yml` with `full_matrix=true` on the release SHA and verify the full result. The tagged release workflow keeps its existing checks.
- The experimental direct resolver compatibility feature gets its own Cargo check in the full tier.
- On branch pushes and pull requests, changes confined to `docs/**` and Markdown files skip test jobs. Changes confined to the extension and documentation run the extension tests and version guard. Other changes select the normal coverage for the event.
- Manual runs default to Linux Checks. Set `full_matrix=true` for all platforms and Linux bundles. `linux_only` limits the platform matrix and `tests_only` omits bundles. Set `test_filter` to run matching library tests on Linux. Set `test_all_targets=true` to include binary and integration targets. Set `vitest_files` to run a space-separated list of frontend test files on its own or alongside a native filter. A focused result does not replace full coverage before merge or release.
- Use one trigger per SHA. If a push triggers `ci.yml`, use that run and verify its `headSha`. Use a manual dispatch when intentionally selecting different coverage. New runs supersede older runs of the same event on the same ref. Pushes and dispatches have separate concurrency groups.

## Working while CI runs

Don't wait idle for a CI run. Watch it in the background (`gh run watch <id> --exit-status` as a background task) and continue with the next item that doesn't depend on its result: the next spec section, preparing a merge on another branch, or writing a review request.

- **Block only when the next step truly depends on the result.** That means pushing a commit stacked on a red commit, fast-forwarding main, tagging, or installing a build.
- **When the run finishes, handle it first:** fix a red run before resuming other work, then pick that work up again.
- **Order queued work so that independent items are always available.** Stack dependent commits locally; push them in batches.
- **This doesn't relax the push rules.** Every push still needs its review and approval, and each SHA gets one CI trigger.

## Installed live qualification in CI

Full-tier runs that build Linux bundles qualify the checksum-verified DEB in a separate 15-minute Ubuntu job. It launches private headless Weston and PulseAudio, then checks interactive startup, local decoded PCM, and Queue Undo during a local crossfade. The startup limit is five seconds or twice the median of the last five available nightly receipts, whichever is lower. Gojira exact playback, the Bandcamp album, the injected Strict fallback and remote pending Queue Undo are informational. Their receipts distinguish observations, unexpected results, provider unavailability and inconclusive runs.

Only projected JSON is uploaded. Each receipt identifies the commit, run and installed executable. The app and controllers run with an isolated profile and receive no provider credentials.

## CI caching

- `Swatinem/rust-cache@v2` uses per-OS/arch `shared-key` values (`ci-test-*`, `ci-release-*`, `ci-prepare-*`) with `save-if` restricted to `main`, release/integration branches, and tags, so new branches and tagged releases start warm.
- `src-tauri/build.rs` watches `../env` only when it already exists so builds without `env` do not rerun `build.rs` on every step; after adding `env`, `touch src-tauri/build.rs`.
- Test and debug CI steps use `mozilla-actions/sccache-action` (`SCCACHE_GHA_ENABLED=true`, `RUSTC_WRAPPER=sccache`, `CARGO_INCREMENTAL=0`) and log `sccache --show-stats`. Release builds (`cargo build --release` and `npm run tauri -- build`) omit `sccache` so shipped artifact hashes stay untouched.

## Releases

Tagged releases (`push` of a `v*` tag, or a dispatch with `tag`) run the same workflow and create a **draft** prerelease only.
- The draft fails before contacting GitHub if the `BURRATA_ACOUSTID_CLIENT_KEY` repository secret is missing or invalid.
- Version notes come from `docs/releases/<version>.md` **in the tagged commit**. Commit them before tagging.

## Bundling tool checksum mismatch

The upstream `linuxdeploy-plugin-appimage` continuous asset is rebuilt monthly. Before updating its SHA-256 in `scripts/release/finalize-appimage.py`, check the upstream build record for the unchanged source commit and verify the downloaded SHA-256 against the digest GitHub publishes for that asset. A different source commit requires review before repinning.

## If a CI build runs out of memory

The optimized build's thin-LTO peak is about 8–10 GB, including swap headroom. If a hosted runner is killed or fails for lack of memory, add a swap-file step to the build job before the Cargo build, or move to a larger runner. **Never** change `[profile.release]` (`lto`, `codegen-units`, `strip`) to make a build fit. That changes the shipped artifact.

## Local resource rules (when you must build or test locally)

- **Free space:** keep `/home` at 4 GB free or more. `burrata-dev check` skips below 3 GB, and the watchdog stops builds at 2 GB. When space runs low, clear rebuildable build outputs and caches and finished project working files first; see `docs/orchestration.md` §9 for the order and for what needs the user's permission.
- Run `scripts/burrata-dev check --worktree PATH` before requesting a Rust push. A warm `cargo check --tests --locked` with one build job took 124 s and peaked at 5.0 GiB without swap. Four jobs exceeded 7.5 GiB, and a 3.5 GiB cap caused an OOM kill. The helper takes the shared lock, requires 8 GiB available RAM to leave a 3 GiB host reserve and meet the measured 5 GiB warm-check peak, and sets `MemorySwapMax=0`. It checks for 3 GiB free on `/home` and stops below 2 GiB free. On exit 3, use the existing exact-SHA gate or an approved focused `test_filter` dispatch if no gate exists.
- A disposable check worktree needs the generated Tauri resources. Stage them from the prepared Burrata checkout, then remove the disposable worktree after the check.
- Run one heavy job at a time, and never run a native build at the same time as another native build or a full Vitest run.
- Use `CARGO_BUILD_JOBS=1` (or `-j1`) and `CARGO_INCREMENTAL=0`. For Vitest, use `--maxWorkers=1`.
- For other approved native checks, run inside a memory-capped scope sized from the measured `MemAvailable` minus about 1 GiB. Set `MemoryHigh` about 0.5 GiB lower. Allow bounded swap (`MemorySwapMax`) only when it is needed to complete, and record `MemoryPeak`.
- Make the compiler the OOM victim: `choom -n 1000 -- cargo …`.
- Put build temp files on disk (`TMPDIR` under `.cache` or `target/tmp`), not on the RAM-backed `/tmp`. Keep a free-disk watchdog at 2 GiB or more.
- Don't change `RUSTFLAGS` or profile settings, so the existing dependency artifacts stay valid.
- The debug test harness may need `RUST_MIN_STACK=16777216` for one known deep Tokio test. Use it **only** for debug tests, never for the qualified release binary.
- Never kill, pause or reconfigure the user's applications or other agents' processes to make room. Ask the user for a memory window instead.

## Developer task helper

Run `scripts/burrata-dev` from a Burrata checkout with an authenticated GitHub CLI.

- `scripts/burrata-dev ci "$(git branch --show-current)"` checks `ci.yml` for the exact published SHA on origin. It reuses a single existing push or manual gate across branches and surfaces ambiguity rather than dispatching. If no gate exists, use `--filter NAME`, `--vitest FILE [FILE ...]`, or `--full` to select coverage for the approved manual dispatch. If an existing gate is reused with explicit coverage flags, the command prints the run ID and exits 4 because it cannot confirm those flags. An exclusive dispatch-attempt marker shared by linked worktrees guards against local races and lost responses. Coordinate cross-host callers and external pushes separately.
- `scripts/burrata-dev ci-watch RUN` waits for that run and extracts panic and error lines when it fails.
- `scripts/burrata-dev artifact RUN` downloads that run’s artifacts to `.cache/ci-artifacts/<sha>-<run>/` and writes `SHA256SUMS` for the files it downloaded. The command pins the GitHub repository and run ID and records the full run head SHA in `artifact-provenance.json`. If a downloaded artifact includes the publisher's `SHA256SUMS.txt`, all listed members must match before the download is moved into place. The provenance records which members matched and which count is covered only by local inventory. An absent publisher manifest leaves a usable local inventory with publisher verification marked unavailable. This check covers listed member bytes. Follow the separate installer qualification checklist for GitHub archive digests, exact installer selection, and qualification status.
- `scripts/burrata-dev check [--worktree PATH]` runs the measured local check with the shared Cargo target, a 15-minute lock wait and a systemd memory cap. It prints compiler error blocks and exits 0 for a pass, 1 for a failure or 3 when resources prevent the check.

### Isolated dev tasks

The npm task layer delegates `dev:artifact`, `dev:check`, `dev:ci` and
`dev:ci-watch` to `scripts/burrata-dev`. Use the push-triggered run when it
already exists and pass its run ID to `dev:ci-watch`.

For the isolated Linux tasks, supply the staged native executable and an
independently obtained, passing `installed-smoke.json` from its CI run. Keep
the executable in its staged package tree and leave that tree stable during
the run. The launcher checks the executable's SHA-256 against the receipt.
The receipt is the trust anchor and should come from the matching GitHub run.
The task layer neither fetches nor installs a package for these commands.

```sh
npm run dev:profile -- --binary /path/to/staged/burrata --qualified-receipt /path/to/installed-smoke.json
mkdir -p .cache
npm run --silent dev:harness -- startup --binary /path/to/staged/burrata --qualified-receipt /path/to/installed-smoke.json > .cache/startup-task.json
npm run dev:receipt -- .cache/startup-task.json
```

The harness cases are
`startup` (interactive timings) and `automation-ready` (a read-only status
probe). Use a Linux user systemd manager, private headless Weston, PulseAudio
and a private D-Bus session. The foreground profile announces its temporary
root so a local client can select its `data/org.burrata.discovery/automation-read.json`.
The whole transient unit uses `MemoryHigh=1988M`, `MemoryMax=2500M` and
`MemorySwapMax=0`. The launcher requires at least 5,572 MiB of Linux
`MemAvailable` to leave a 3 GiB host reserve. It checks before starting a unit.
Ctrl-C waits for the exact unit to stop and reports a cleanup failure if it
cannot confirm the stop within 28 seconds. The unit has a five-minute runtime
ceiling. The processes, profile data, configuration, cache, display and audio belong
to that invocation. The receipt task projects bounded build identity and
typed checks into a private JSON file under `.cache/evidence/`. It accepts
both the installed CI receipt and a successful task receipt.

### Recovering a rejected CI dispatch

If GitHub authoritatively rejected the request before execution, the branch owner
can clear the attempt marker after checking the exact repository and SHA for any
push or dispatch gate and confirming no caller is still submitting. Find the
common Git directory with `git rev-parse --path-format=absolute --git-common-dir`.
Remove only its `burrata-ci-gates/<owner>/<repo>/<full-sha>.dispatch-attempted`
file, using the lowercase GitHub owner and repo. Resolve the rejection, then
rerun `burrata-dev ci` so it checks for an existing gate again. Keep the marker
after a timeout, transport error, or uncertain outcome. An empty run list by
itself does not establish rejection.
