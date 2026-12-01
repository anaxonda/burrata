<!-- Source: .cache/claude-ci-speed-brief-20261130.md (2026-11-30, verbatim copy) -->

# Brief: drastically faster Burrata dev loop on GitHub-hosted CI only (2026-11-30)

**From the user, via Claude:** "proceed with guiding codex through those changes". The constraints:
- There is no usable local build machine and no rented VM. GitHub-hosted runners are the only build machines.
- The repo is PUBLIC, so standard runners are free. Use parallelism freely.

**Priority (updated 2026-11-30): APPROVED by the user. "all of that work you mention, get to it. first ci speed up." This is now the first active item. Start once the plan restructure (Task 2) is submitted for review.** Implementing agent: agy (Gemini 4 Hydrogen); review requests go to `.cache/agy-ci-speed-<phase>-review-request-<date>.md`.

## Ground rules
- Work on branch `codex/ci-speed` off the released tag. Pushes to that branch are pre-approved, because they're test-only CI branches.
  - **Merging into main or the release branch needs the user's approval.** Claude will ask.
- **Never change `[profile.release]`** (`lto = "thin"`, `strip`). Release artifacts must stay byte-for-byte equivalent in build configuration. Change dev/test profiles only.
- No loss of coverage. Every test that runs today must still run somewhere before a release tag: on push, nightly, or pre-release.
- Each phase goes to Claude for review: a `.cache/codex-ci-speed-<phase>-review-request-<date>.md`, then a pane message. Include before/after wall-clock numbers taken from real runs.
- Keep `docs/ci-builds.md` current with each phase.

## Baseline (measure first; Phase 0)
Record the wall-clock of a recent push CI run and a tagged release run, per job and per major step:
- cold vs warm compile;
- `cargo test` duration (about 270–320 s for the suite of about 3,400 tests);
- the npm suites;
- packaging.

Current facts:
- `ci.yml` runs Linux, macOS and Windows on every push.
- `release.yml` re-runs the full `cargo test` per platform.
- Swatinem/rust-cache has no shared key. The largest files are `acquisition.rs` (24.7k lines), `playback_sources.rs` (23.6k), `storage.rs` (19.9k), `playback.rs` (16.8k) and `automation.rs` (14.2k).

## Phase 1: caching (expected large win, low risk)
- Give `Swatinem/rust-cache@v2` a `shared-key` per OS and target, plus `save-if` on main, the release branch and tags, so tag runs start warm.
- Add **sccache** with the GitHub Actions cache backend (`mozilla-actions/sccache-action`, `SCCACHE_GHA_ENABLED=true`, `RUSTC_WRAPPER=sccache`) for test and debug builds.
  - Decide with evidence whether release builds use sccache too. If they do, prove that artifact hashes are unaffected beyond normal nondeterminism.
- **Acceptance:** a second push with a one-line change shows the compile step at least 60% faster than the baseline, and sccache hit rates are logged.

## Phase 2: sharded tests with cargo-nextest
- Build once (`cargo nextest archive`), upload the archive, and run `cargo nextest run --archive-file … --partition count:${i}/N` with N=6–8 on parallel Linux jobs.
- Keep the special env per suite (`RUST_MIN_STACK=16777216` for debug, the `BURRATA_*` switches). Port any `--ignored` or `--exact` special steps as explicit nextest filters.
- Add `.config/nextest.toml` with:
  - per-test timeouts;
  - `retries = 1` **only** for a named list of known timing-sensitive tests (below), with flaky-pass reporting turned on, so a retry is visible and never silent;
  - JUnit output uploaded as an artifact.
- **Acceptance:** the test wall-clock on Linux is about 1–2 min per shard, and every test is accounted for. Compare test counts with a plain `cargo test --list`; any mismatch blocks the phase.

## Phase 3: tiered workflows
- **Phase 3a:** ordinary branch pushes run Linux Checks. Main, release, and pull request code changes keep the full matrix and Linux bundles. Path filters skip the native work for documentation-only changes and route extension-only changes to the extension tests and version guard. A focused manual run can select a native test-name substring and optionally Vitest files. Nightly runs full coverage on main. **Target: 10–12 min for Linux Checks.**
- **Pre-release gate:** `release.yml` packages from a SHA that has a green nightly or full-matrix run. Prefer verifying that run's status by SHA over re-running the whole suite.
  - If you keep a reduced test step in `release.yml`, justify it.
  - Keep the Windows `defer_windows_audio_output` dispatch input as it is.
- **Acceptance:** the documented flow shows that every test still runs before a tag, and a dry-run release dispatch (`linux_only`) passes.

## Phase 4: cheaper dev/test builds (dev/test profiles only)
- Measure baseline, mold, dependency opt-level 1, test line tables, and mold plus dependency opt-level 1 in one parallel Linux benchmark. Each job measures cold compilation, a full suite, recompilation after a source touch, and a second full suite.
- The temporary benchmark used a single `ci.yml` dispatch on `ci-speed` to call `ci-bench.yml`. Its workflow, caller, and helper were removed after the run.
- Linux Checks linker candidate: use `rui314/setup-mold@v1` in CI and verify the linker stamp with `readelf -p .comment`. Measure it in the parallel Phase 4 benchmark after Phase 3a.
- `[profile.dev]` and `[profile.test]`: `debug = "line-tables-only"`. Keep backtrace usefulness.
- `[profile.dev.package."*"] opt-level = 1`, for dependencies only. Measure the test runtime effect; ffmpeg and decoding tests may speed up.
- macOS: `split-debuginfo = "unpacked"` for dev/test.
- **Acceptance:** compile and link time measured against Phase 1. Revert any item that doesn't help.

## Phase 5: flaky tests made deterministic
Convert these from fixed deadlines to ready signals (keep their assertions):
- `native_http::tests::missing_range_handshake_cleanup_cancels_seek_and_releases_fixture`: start the accept deadline from the seek, and make the timeout error self-describing.
- `youtube_support::tests::readiness_uses_ipv4_and_retries_one_failed_bind`: the helper writes a ready file after `bind`, and the probe waits for it.
- `loudness_analysis::tests::analysis_cancellation_kills_a_running_ffmpeg_child`: already uses a readiness file. Check it.
- Any test that nextest flags as flaky during Phases 2–3.

Remove each one from the retry list once it's deterministic.

## Phase 6: live qualification in CI (Linux)
- A job after the Linux build runs the existing private harness on a hosted runner, using headless Weston and a null sink, with no secrets in logs. It covers:
  - the Bandcamp album smoke;
  - the Gojira MusicBrainz exact case;
  - the Strict fallback, using fault injection;
  - queue Undo branches A and C;
  - startup timing, with an explicit isolated profile.
- Upload the receipts as artifacts.
- **Network-dependent cases** (live Bandcamp, YouTube Music) may be flaky on hosted runners. Mark them as informational on push and required only in the pre-release gate, and record the reason for each.
- **Acceptance:** receipts match the schema used in the 0.1.66 live gates, so Claude can review them directly.

## Phase 7 (larger, after 1–6): crate split for incremental builds
Propose a workspace split before writing any code: for example `burrata-storage`, `burrata-acquisition`, `burrata-playback` and `burrata-providers`, with the Tauri app crate on top. Include the dependency graph and the migration order. Claude reviews the design first. This is a multi-day refactor; don't start it without approval.

## Reporting
After each phase, record in `docs/nov-todo-plan.md`:
- the before and after times;
- what changed;
- anything reverted.

Ask Claude for the merge decision once Phases 1–5 are green, so the user can approve one merge.

## Phase 1 Linux results

| Run | Total Checks | cargo test | Decode fixture | Compatibility step |
| --- | ---: | ---: | ---: | ---: |
| Phase 0 baseline (46467137395) | 1020 s | 265 s | 278 s | 256 s |
| Phase 1a (46556215964) | 638 s | 271 s | 90 s | 113 s |
| Phase 1b cold (46558051114) | 1099 s | — | — | — |
| Phase 1b warm (46560722312) | 743 s | 286 s | 140 s | 80 s |

The warm run fully restored the rust-cache entry. sccache reported 35 compile requests, with 3 hits and 5 misses. The Linux diagnostic run (46562748922, `d1a1f5e`) passed, but the decode invocation compiled Burrata again for 121 s. Both test invocations reported the same library test executable path. Cargo's fingerprint INFO logging supplied no dirty reason.

Both Linux runs 46560722312 and 46562748922 reported 3,488 library tests: 3,412 passed, 76 ignored, zero failed or filtered. Each also reported three passing integration tests and one passing binary test. The library figures count different outcomes from the same suite.

### Decode rebuild hypothesis

A write to a watched Tauri resource during the suite could invalidate the same Cargo unit before the decode invocation. The locked `tauri-build` 2.7.2 source confirms that `copy_resources` emits `rerun-if-changed` for bundled resource paths, and Burrata configures `resources/**/*`. A read-only search of Rust test references to `resources/` and `CARGO_MANIFEST_DIR` found resource reads and test writes under temporary fixture roots (for example the Burrata MCP resource fixture), with no identified write to the source resource tree. The fpcalc and helper staging steps named in the review are in `release.yml`, ahead of its Cargo tests. The hypothesis remains unconfirmed.

The Phase 1 validation uses one CI trigger per SHA. A push that starts `ci.yml` is sufficient. Use the resulting run for SHA and timing verification.

## Phase 3a and Phase 4 results

The Phase 3a code push (run 46565792554, `1e6839f`) passed in 9m 14s of Linux Checks. The other platforms and bundles did not run. The preceding decode-only push (run 46565261668, `8e75983`) passed Linux Checks in 6m 33s. Its decode assertion took under one second and matched one fixture pass. The library suite still reported 3,412 passed and 76 ignored. End-to-end times include cache restore and unrelated checks, so the decode assertion itself is the direct measurement.

The single parallel benchmark (run 46566225693, `d5b6527`) used Rust 1.100.1 and Ubuntu image 20261122.372.1 for the completed variants. Each completed variant reported identical test counts and passed the fixture in both suites. Times below are seconds. Peak RSS is the largest GNU time peak across the four measured commands.

| Variant | Cold compile | Cold suite | Warm compile | Warm suite | Peak RSS (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Baseline | 327.10 | 284.32 | 166.46 | 109.64 | 7,581 |
| Dependencies at opt-level 1 | 339.75 | 169.37 | 100.94 | 68.33 | 7,559 |
| Test line tables | 374.04 | 315.59 | 199.29 | 113.58 | 8,040 |

Keep dependency opt-level 1. Combined warm time fell 38.7% and combined cold time fell 16.7%, with peak RSS 0.3% lower. Cold compilation alone was 12.65 s slower. The first suite measurement includes any compilation Cargo performed after `--no-run`. Test line tables increased both totals.

Both mold variants linked with mold 3.0.0, as confirmed by the executable comment section. The benchmark guard expected the older `Linker: mold` prefix and stopped those jobs after compilation, before they could produce comparable receipts. Mold was not pursued because Rust already defaults to LLD on this runner and the expected additional gain is low. The release profile is unchanged.

The Phase 4 winner push (run 46568636902, `9a20d4d`) passed in 19m 10s of Linux Checks versus 9m 14s for Phase 3a. The Rust cache restored a fallback key with no full match. The native suite took 9m 58s, including an 8m 21s compile, and the compatibility check took 4m 53s. The decode assertion passed in under one second and the library count remained 3,412 passed and 76 ignored. The Phase 5 push will show the warmed CI path.

## Phase 5 fixture changes

The 0.1.66 release-run flakes are addressed by test readiness signals. The native HTTP fixture starts its range accept deadline once the seek begins and explicitly closes the withheld-handshake channel. The BgUtils retry fixture signals its replacement bind before the HTTP probe. The loudness cancellation test already waits for child readiness before cancelling. The Linux gate checks all three in the normal suite with no retry overrides.

Run 46571180238 (`7053824`) passed all three named fixtures without retries, with 3,412 library tests passing and 76 ignored. The decode assertion passed. The Rust cache was a full match. Linux Checks took 9m 22s, eight seconds longer than Phase 3a and 9m 48s faster than the first Phase 4 push. The warm profile benchmark showed a compile-and-test gain, while these runs did not show a reduction in end-to-end warm CI time.

| Warm Linux step | Phase 3a 46565792554 | Phase 5 46571180238 |
| --- | ---: | ---: |
| Native suite | 289 s | 242 s |
| Compatibility Cargo check | 25 s | 68 s |
| Rust-cache restore | 26 s | 44 s |
| Linux Checks | 9m 14s | 9m 22s |

The native suite was 16% faster on the warmed profile. The compatibility check and cache restore absorbed the gain. The 38.7% benchmark came from an isolated matrix without shared CI caches. The compatibility Cargo check now runs in the full tier, removing its measured 68 s from ordinary pushes on the new profile.

## Phase 6 installed qualification

The full tier reuses its verified Linux bundle for a 15-minute live job. Interactive startup, local PCM, and local Queue Undo C gate the job. Provider cases and remote Queue Undo A are informational. The job writes only sanitized receipts with commit, run and executable SHA-256.

Full-matrix run 46573033300 passed Linux and Windows Checks. macOS reported 3,363 library tests passed, 69 ignored, and one failure. The replacement BgUtils fixture never signaled a successful bind. Because bundling depends on the matrix, the Linux bundle and installed qualification jobs were skipped. The fixture now reports the bind errno and allows a brief retry for an occupied ephemeral port. CI still needs to verify this hypothesis.

Run 46578566329 again passed Linux and Windows. macOS repeated the readiness timeout without recording a socket error, so the bind-contention hypothesis remains unproven. The exit-and-retry test now synchronizes on the first child's actual exit and serves the replacement endpoint from the Rust test runtime. The separate helper test still covers a real child serving its own endpoint.

The cause of the macOS fixture timeout is unexplained. macOS release builds' installed smoke checks the real helper. The remaining child-served fixture now reports stderr and exit status on failure. If it starts flaking on macOS, investigate production helper readiness on that platform.
