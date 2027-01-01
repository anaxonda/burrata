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

- **Tiers.** `ci.yml` has two tiers, selected by the "Select CI coverage" job:
  - **Light (every push to a feature or integration branch, and pull requests):** Linux Checks, Frontend tests, Web UI browser smoke. The extension job runs for extension-only changes.
  - **Full (adds Windows and macOS Checks, Linux configured bundle targets, installed live qualification and the Android APK):** only for (a) tag pushes and pushes to `release` or `release/**`, (b) the nightly schedule on main, (c) `workflow_dispatch` with `full_matrix=true`, or (d) a pull request carrying the **`full-ci`** label. Pushes to `main` are light; the nightly run covers main.
- **Path filters** (push and pull request): docs and Markdown only skip all test jobs; extension-only runs the extension tests and version guard; **UI-only** changes (`src/**`, `static/**`, `public/**`, `index.html`, `vite.config.*`, `svelte.config.*`) skip the Cargo build and tests and run `UI-only checks (ubuntu-22.04)` instead (secrets audit, contracts, `npm run check`, extension/MCP/player tests, builds) plus Frontend tests and the web smoke. Anything else is a Rust-affecting change and runs Linux Checks. Manual and scheduled runs ignore the filters.
- **Requesting a full matrix:** `gh workflow run ci.yml --ref <branch> -f full_matrix=true` (the full tier now includes the Android APK; `android_release` still needs `android=true`), or add the `full-ci` label to the PR (labelling with anything else does not restart CI). Do this once on the release candidate SHA, not per push.
- **Required checks:** job names are unchanged (`Checks (ubuntu-22.04)`, `Checks (macos-15)`, `Checks (windows-2022)`, `Frontend tests (ubuntu-22.04)`, ...). The only new name is `UI-only checks (ubuntu-22.04)`. Windows, macOS and bundle checks are now skipped on ordinary pushes and unlabelled PRs; if branch protection requires them, either drop them from the required list or require the `full-ci` label before merge. A skipped required job counts as passing.
- The experimental direct resolver compatibility feature gets its own Cargo check in the full tier.
- Manual runs default to Linux Checks. Set `full_matrix=true` for all platforms and Linux bundles. `linux_only` limits the platform matrix and `tests_only` omits bundles. Set `test_filter` to run matching library tests on Linux. Set `test_all_targets=true` to include binary and integration targets. Set `vitest_files` to run a space-separated list of frontend test files on its own or alongside a native filter. A focused result does not replace full coverage before merge or release.
- Use one trigger per SHA. If a push triggers `ci.yml`, use that run and verify its `headSha`. Use a manual dispatch when intentionally selecting different coverage. New runs supersede older runs of the same event on the same ref. Pushes and dispatches have separate concurrency groups.

## Fast development loop

Most failed CI rounds were things a local check catches: a test asserting an old default, a Unix-only API in a test that also runs on Windows, shared process-wide test state, or a new job missing an apt package. Use this loop to avoid them.

- **Heavy commands go through `scripts/dev/heavy`**: `scripts/dev/heavy cargo test --locked -p burrata-store`, `scripts/dev/heavy npm test`. It enforces the machine-wide two-slot build limit across all worktrees and agents, shares one sccache compile cache (with `SCCACHE_BASEDIRS=~/projects`, so the same commit in two worktrees hits: measured 92% -> 97.6% on a second worktree), links with mold and runs at the lowest CPU and I/O priority. It also sets `RUST_MIN_STACK=16777216` (debug-build tests overflow otherwise). Use your own `CARGO_TARGET_DIR` per worktree and delete it when the work is done. After each `cargo` command `heavy` runs `scripts/dev/prune-build-outputs` on that worktree's target dir: under `target/*/build/<pkg>/` it keeps the newest hash dir per package and kind (build-script compile vs run) plus anything modified in the last 6 h (`BURRATA_PRUNE_KEEP_HOURS`), removes the rest and logs the space freed. It skips a profile while another cargo holds its `.cargo-lock`/`.cargo-build-lock` (it takes that lock while pruning). `BURRATA_PRUNE=0` disables it; `prune-build-outputs --dry-run` previews.
- **Pre-push gate (default).** The tracked `.githooks/pre-push` runs `scripts/dev/prepush-check --hook` on every `git push` from every worktree, so a red push is caught locally. Enable it once per clone with `scripts/dev/install-hooks` (it runs `git config core.hooksPath .githooks`; the setting is shared by all worktrees and each worktree runs its own checked-out hook, so a worktree needs a base that contains `.githooks/`). The hook diffs against the remote tip being pushed, takes a fast path for docs-only (secrets audit only) and UI-only diffs (no Rust scans, no cargo build), and uses the `--quick` profile for Rust diffs. Tag pushes and branch deletions are not checked. Emergency escape: `BURRATA_SKIP_PREPUSH=1 git push ...` (prints a loud warning; CI may then fail). `scripts/dev/install-hooks --status` / `--uninstall`. Running it by hand:
- **Before every push run `scripts/dev/prepush-check`.** It diffs against the branch upstream (or the merge-base with `origin/main`; override with `--base <ref>`) and runs, through `heavy`: `cargo fmt --check`, `scripts/burrata-dev check`, tests of every changed workspace crate, src-tauri lib tests filtered to the changed modules, `vitest related`, `npm run check`, `scripts/check_contracts.py` and the MCP tests. It also runs three static scans: **stale-default** (a changed constant or default whose old value appears on an added or edited test line, including new untracked tests), **platform** (Unix-only APIs in changed Rust test code outside `cfg(unix)`) and **ci-deps** (CI jobs that build `libdbus-sys` dependents without `libdbus-1-dev`, or whose apt list is missing packages the main Checks job installs). Use `--quick` mid-round for scans, fmt and changed-crate tests. It also runs `scripts/burrata-dev check` for any change under `src-tauri/`, including deletions. The src-tauri lib tests run only for the affected modules; `--full` runs the whole lib suite. **Hang protection:** every step has a wall-clock limit (`--step-timeout`, default 3600 s, `BURRATA_STEP_TIMEOUT`), and cargo test steps watch libtest's "has been running for over 60 seconds" lines: a test still running after `--test-timeout` seconds (default 300, `BURRATA_TEST_TIMEOUT`) kills the run and appears in the table as `FAIL` under its test name. It prints a summary table and exits non-zero on failure. Candidates from the stale-default scan are hints (the identifier must sit on the same line as the old value): fix the test or confirm it is unrelated. It also runs `scripts/audit_secrets.py` (CI fails on it): test credentials must contain a placeholder word such as `fake`, `example`, `dummy`, `sample` or `redacted` (see `PLACEHOLDER` in that script). Without an upstream the base is the merge-base with the local `claude-step-s` branch when related, then `origin/main` after a best-effort fetch; untracked files under `src-tauri/permissions/autogenerated` and `src-tauri/resources` are ignored.
- **After merging parallel branches**, run `scripts/dev/prepush-check --integration --base <commit-before-first-merge>` before pushing the combined tree. Use the saved commit so the range includes every branch. Integration always runs `npx vitest run` and `scripts/burrata-dev check`, even for backend-only merges. It runs unfiltered Cargo tests for each touched workspace package (including desktop) and standalone crate, plus the usual scans and script checks. Choose one of `--quick`, `--full` or `--integration`.
- **CI tiers:**
  0. Plain push to an integration or feature branch: light tier automatically (no dispatch needed; use that run).
  1. Per round: `gh workflow run ci.yml --ref <branch> -f linux_only=true` (optionally `-f test_filter=<module>` or `-f vitest_files="..."`). One trigger per SHA.
  2. Before moving main or tagging: `gh workflow run ci.yml --ref <branch> -f full_matrix=true`.
  3. Installers (`release.yml`) only for builds that will be installed and checked live.
- **Fast live check without an installer:** `scripts/dev/live-debug` builds the debug app through `heavy` (shared sccache), launches it with `launch-current.sh --isolated-profile` conventions (fresh `/tmp/burrata-launch.*` profile, `BURRATA_ISOLATED_MUSIC_ROOT` under it, never the user's profile or `~/Music`) on a private headless display (Xvfb, else Xvnc, else weston), a private D-Bus bus with `fake-secret-service.py` (no keyring) and a throwaway muted null sink (it refuses to start without one), waits for the authenticated MCP handshake, then either holds until Ctrl-C or runs `-- CMD` with `DISPLAY`, `BURRATA_DATA_DIR` (so `burrata-cli` finds the automation endpoint) and `BURRATA_ISOLATED_MUSIC_ROOT` set, and tears everything down. `--no-build` reuses the existing debug binary; `--shot FILE` saves a screenshot; `.cache/live-debug/env` can be sourced from another shell. It needs port 1420 free (it owns its Vite server). Use it for UI and endpoint checks of a work-in-progress change; playback acceptance still uses the CI-built artifact.
- **Flaky tests:** a test that fails once in CI and passes on rerun is a bug to fix in the same round, not to rerun. Find the root cause (real timers, `waitFor` timeouts, shared process-wide state, ordering between a fixture and the code under test) and make the wait deterministic: fake timers, awaiting the observable event, a per-test lock or per-test state. Raise a timeout only as a last resort, with a comment saying why. A quarantine (`it.skip` or `#[ignore]`) needs a plan item with the root cause and an owner. Confirm a fix by running the file 5 times through `scripts/dev/heavy`.
- **Bottlenecks:** `scripts/dev/bottleneck-report` prints CI pass/fail/cancel counts, median workflow and job durations, top failing jobs, local load, memory and disk, sccache hit rate and target-directory sizes (read-only). Run it at each milestone.

## Working while CI runs

Don't wait idle for a CI run. Watch it in the background (`gh run watch <id> --exit-status` as a background task) and continue with the next item that doesn't depend on its result: the next spec section, preparing a merge on another branch, or writing a review request.

- **Block only when the next step truly depends on the result.** That means pushing a commit stacked on a red commit, fast-forwarding main, tagging, or installing a build.
- **When the run finishes, handle it first:** fix a red run before resuming other work, then pick that work up again.
- **Order queued work so that independent items are always available.** Stack dependent commits locally; push them in batches.
- **This doesn't relax the push rules.** Every push still needs its review and approval, and each SHA gets one CI trigger.

## Development checks with generated playback fixtures

To check the Linux packages, daemon, CLI and browser player without the
optional public playback observations, use one manual run on a reviewed
development branch.

```bash
gh workflow run ci.yml --ref <branch> -f full_matrix=true -f fixture_qualification=true -f android=true
```

Keep the bundle jobs enabled and leave the platform and test filters unset.
The run checks all workspace members on Linux, preserving the four separate
crate receipts. It also runs the macOS and Windows checks and builds an
Android debug APK. The installed Linux playback tests use generated media.
The report marks the four optional public cases as unrun.

Verify the run's commit before using its artifacts. The short-lived
`fixture-daemon-linux-x64-<full-commit-sha>` artifact contains a Linux x64
daemon, the CLI, web assets and tools in a tarball with a SHA-256 checksum.
Follow the [daemon installation guide](daemon.md#install) to check the
checksum and unpack the tarball in a new directory. For a smoke test run
`bash scripts/release/smoke-daemon-cli.sh <unpacked-directory>` on Linux x64
with Bubblewrap. The test uses a temporary profile and private loopback.
This run leaves publication and release checks separate.

## Installed live qualification in CI

Full-tier runs that build Linux bundles qualify the checksum-verified DEB in a separate 15-minute Ubuntu job. It launches private headless Weston and PulseAudio, then checks interactive startup, local decoded PCM, and Queue Undo during a local crossfade. The startup limit is five seconds or twice the median of the last five available nightly receipts, whichever is lower. Gojira exact playback, the Bandcamp album, the injected Strict fallback and remote pending Queue Undo are informational. Their receipts distinguish observations, unexpected results, provider unavailability and inconclusive runs.

Only projected JSON is uploaded. Each receipt identifies the commit, run and installed executable. The app and controllers run with an isolated profile and receive no provider credentials.

## CI caching

- `Swatinem/rust-cache@v2` uses per-OS/arch `shared-key` values (`ci-test-*`, `ci-release-*`, `ci-prepare-*`) with `save-if` restricted to `main`, release branches, any branch whose name contains `integration`, and tags, so new branches and tagged releases start warm.
- `src-tauri/build.rs` watches `../env` only when it already exists so builds without `env` do not rerun `build.rs` on every step; after adding `env`, `touch src-tauri/build.rs`.
- Test and debug CI steps use `mozilla-actions/sccache-action` (`SCCACHE_GHA_ENABLED=true`, `RUSTC_WRAPPER=sccache`, `CARGO_INCREMENTAL=0`) and log `sccache --show-stats`. Release builds (`cargo build --release` and `npm run tauri -- build`) omit `sccache` so shipped artifact hashes stay untouched.

## Measured cache behaviour (2026-12-19)

sccache hit rate is 99.7% on Linux Checks and the web smoke (1400 and 843 compile requests, 3 and 2 misses), so compilation is cheap and test execution dominates. The `rust-cache` entries (`ci-test-*-mold`, `ci-test-Windows`, `ci-test-macOS`, `ci-web-smoke`) exist and hit on main. Before this change `pi-release-integration` never saved its own cache because `save-if` only matched `codex/integration-*`. Linux already links with mold; `[profile.test]` has `debug = 0` and dependencies `debug = 0`, so no further debuginfo savings are available.

## Releases

Tagged releases (`push` of a `v*` tag, or a dispatch with `tag`) run the same workflow and create a **draft** prerelease only.

- **CI gate.** `release.yml` starts with a `ci-gate` job (`scripts/release/verify-ci-for-sha.py`) that requires a successful `ci.yml` run for the exact commit and waits up to 120 minutes for one that is still running (a tag push starts both workflows). No green CI for the SHA means no release build. Emergency escape: dispatch with `skip_ci_gate=true` (prints a warning; also repeats the tests). The weekly schedule is not gated.
- **No duplicate tests.** When that CI run covered the full matrix (Linux, macOS, Windows Checks and Frontend tests all green), the release build skips `cargo test --workspace`, the decode-fixture assertion and the `npm` check/test suites it would repeat. Installers are still built per target with the release profile, signed and smoke-tested, because CI's Linux bundles are built without the AcoustID key, provenance and daemon packaging and CI never builds Windows or macOS installers, so CI binaries cannot be re-published. Release flow: push the RC, add a full-matrix run (`full_matrix=true`, or the tag push itself), then dispatch or tag.
- The draft requires the signed Android arm64 APK and its corresponding source archive from the tagged commit. The APK is a main download; the source archive and Android inventory go in the supporting downloads. Missing signing inputs fail the Android job rather than substituting a debug APK.
- The draft fails before contacting GitHub if the `BURRATA_ACOUSTID_CLIENT_KEY` repository secret is missing or invalid.
- Version notes come from `docs/releases/<version>.md` **in the tagged commit**. Commit them before tagging.

## Bundling tool checksum mismatch

The upstream `linuxdeploy-plugin-appimage` continuous asset is rebuilt monthly. Before updating its SHA-256 in `scripts/release/finalize-appimage.py`, check the upstream build record for the unchanged source commit and verify the downloaded SHA-256 against the digest GitHub publishes for that asset. A different source commit requires review before repinning.

## If a CI build runs out of memory

The optimized build's thin-LTO peak is about 8–10 GB, including swap headroom. If a hosted runner is killed or fails for lack of memory, add a swap-file step to the build job before the Cargo build, or move to a larger runner. **Never** change `[profile.release]` (`lto`, `codegen-units`, `strip`) to make a build fit. That changes the shipped artifact.

## Local resource rules (when you must build or test locally)

- **Free space:** keep `/home` at 4 GB free or more. `burrata-dev check` skips below 3 GB, and the watchdog stops builds at 2 GB. When space runs low, clear rebuildable build outputs and caches and finished project working files first; see `docs/orchestration.md` §9 for the order and for what needs the user's permission.
- Run `scripts/burrata-dev check --worktree PATH` before requesting a Rust push. A warm `cargo check --tests --locked` with one build job took 124 s and peaked at 5.0 GiB without swap. Four jobs exceeded 7.5 GiB, and a 3.5 GiB cap caused an OOM kill. The helper takes the shared lock, checks for 6 GiB available RAM and 3 GiB free on `/home`, and stops below 2 GiB free. On exit 3, use a focused CI `test_filter` dispatch as the single trigger for that SHA.
- A disposable check worktree needs the generated Tauri resources. Stage them from the prepared Burrata checkout, then remove the disposable worktree after the check.
- Run one heavy job at a time, and never run a native build at the same time as another native build or a full Vitest run.
- Use `CARGO_BUILD_JOBS=1` (or `-j1`) and `CARGO_INCREMENTAL=0`. For Vitest, use `--maxWorkers=1`.
- Run inside a memory-capped scope sized from the measured `MemAvailable` minus about 1 GiB. Set `MemoryHigh` about 0.5 GiB lower. Allow bounded swap (`MemorySwapMax`) only when it is needed to complete, and record `MemoryPeak`.
- Make the compiler the OOM victim: `choom -n 1000 -- cargo …`.
- Put build temp files on disk (`TMPDIR` under `.cache` or `target/tmp`), not on the RAM-backed `/tmp`. Keep a free-disk watchdog at 2 GiB or more.
- Don't change `RUSTFLAGS` or profile settings, so the existing dependency artifacts stay valid.
- The debug test harness may need `RUST_MIN_STACK=16777216` for one known deep Tokio test. Use it **only** for debug tests, never for the qualified release binary.
- Never kill, pause or reconfigure the user's applications or other agents' processes to make room. Ask the user for a memory window instead.

## Developer task helper

Run `scripts/burrata-dev` from a Burrata checkout with an authenticated GitHub CLI.

- `scripts/burrata-dev ci "$(git branch --show-current)"` dispatches `ci.yml` and verifies the run against the branch SHA published on origin. Use `--filter NAME`, `--vitest FILE [FILE ...]`, or `--full` to select coverage. For a push-triggered run, use `ci-watch` with its existing run ID.
- `scripts/burrata-dev ci-watch RUN` waits for that run and extracts panic and error lines when it fails.
- `scripts/burrata-dev artifact RUN` downloads that run’s artifacts to `.cache/ci-artifacts/<sha>-<run>/` and writes `SHA256SUMS` for the files it downloaded.
- `scripts/burrata-dev check [--worktree PATH]` runs the measured local check with a per-worktree target under `.cache/check-target/<worktree>` (dirs of removed worktrees are pruned; sccache keeps rebuilds cheap), a 15-minute lock wait and a systemd memory cap. It prints compiler error blocks and exits 0 for a pass, 1 for a failure or 3 when resources prevent the check.


## Merging automation tool additions

Keep existing entries in published order in `crates/burrata-service/data/commands.json`.
Append one tool per line and run `scripts/dev/regen-tool-golden` from the repository root.
Review the updated test counts in `catalog.rs` and the ordered fixture in
`src-tauri/tests/fixtures/automation_tools.golden.json` with the tool change.

If two branches append tools, run `scripts/dev/regen-tool-golden --merge` immediately
after Git reports the conflict, before editing or staging any of those three files.
It reads Git's index stages, keeps our additions first, then adds theirs and
recalculates the pins even if Git merged identical count changes cleanly.
Review the three files, stage them and run `scripts/dev/regen-tool-golden --check`.
The script leaves staging and the merge commit to the reviewer.
For duplicate names, changes to existing tools or unrelated catalog conflicts,
resolve the source and test code manually, stage the resolutions, regenerate
and inspect the diff before staging the final results. The Rust byte comparisons
remain the authority for the published fixture.

## Installer downloads

Use `scripts/dev/fetch-installer <run-id-or-sha>` with the default installer cache.
The script rejects paths resolving under `/tmp/claude-*`. Linux CI includes
`SIZES.txt` in the SHA-256 manifest. Each file must match its byte count and digest
before publication. Older artifacts without size metadata must be nonempty and
pass all SHA-256 checks.

### Measuring device sync in CI

Run both ignored measurements in the same job with synthetic data and one test at a time.

```bash
export TMPDIR="$PWD/.cache/tmp"
mkdir -p "$TMPDIR"
BURRATA_SYNC_FIXTURE_TRACE=1 BURRATA_DB_METRICS=1 BURRATA_SYNC_SAMPLES=20 \
  cargo test -p burrata-daemon --test device_sync -- measure_ --ignored --nocapture --test-threads=1
```

To measure one case, replace `measure_` with `measure_edit_delay_and_idle_calls` or `measure_first_sync_of_a_large_playlist`. The first prints direct and relayed median, p95 and maximum delay. Count `phase=request start` lines between the idle markers for idle exchange calls. The second prints the first sync time for a 10,000-entry playlist.
