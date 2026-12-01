# Plan addition (doc-only): control surfaces, automated testing and the headless path (Claude, 2026-12-01)

**Current state:** the desktop app runs a loopback-only HTTP automation endpoint (bearer token in `automation.json`). `mcp/server.js` proxies about 150 tools over stdio, and the tools poll.

## A. Near-term API improvements (Engineering item 6, extends 6a)
- [ ] **Compact responses:** a compact track projection by default (no provenance blob unless `include=provenance`), a `fields` selector, a `get_status_summary` tool, and bounded page sizes. Today `get_app_status` returns about 58k characters, and a diagnostics page 75–160k.
- [ ] **`explain_playback_failure(trackId | operationId)`:** the ordered decision chain — the providers tried; each candidate's gate and identity verdict, with the reason (for example `ParsingIncomplete`, length 274 against 235, artist conflict); the terminal category; and the message shown.
- [ ] **Forgiving inputs:** every tool accepts a `trackId`, a URL or a provider and ID. For example, `inspect_audio_source` must not require a full candidate object with `formats`.
- [ ] **Library integrity:** `check_library_files` (records whose files are missing, grouped by root) and `relocate_assets(oldRoot, newRoot)` (preview, then apply, with undo). Shared with the "Organize existing downloads" spec.
- [ ] **Scoped tokens:** separate read, control and manage tokens, with agents defaulting to **read**. That enforces "don't disturb the user's live instance" technically.

## B. Automated testing surfaces
- [ ] **`replay_operation(operationId)`:** rerun the gate, matcher and identity checks *offline*, using the candidates and extractor metadata recorded in diagnostics, and return the verdicts under the current code. That turns any real failure into a regression fixture (today's Lamomali, *Mi Gente* and *De Tu Casa* traces). Requires recording each candidate's sanitized extractor metadata in diagnostics.
- [ ] **Record and replay provider responses:** an isolated-profile switch that records provider HTTP and extractor responses, sanitized, and replays them deterministically. Offline reproduction of search, matching and playback, independent of YouTube, SoundCloud or MusicBrainz availability, and of GitHub runner IP blocks.
- [ ] **Generalized fault injection over the API** (extending the existing `youtube-extractor-refused`): timeouts, 403 or 429, an empty search, slow extraction, an unavailable stream and a missing local file. Isolated profiles only.
- [ ] **Scenario seeding:** `seed_test_library(fixture)` builds an isolated profile with given tracks, assets (including deliberately missing files), playlists and settings in one call, so tests don't have to drive the UI to set up state.
- [ ] **`wait_for(condition, timeout)`** for playback state, queue revision, first audio, a job's completion and a UI element's visibility. That replaces sleeps and polling in harnesses, and removes timing flakiness.
- [ ] **Assertions on the audio sink:** expose first-audio, non-silent-PCM and progress-pacing checks as direct API results. The existing `inspect_native_output` would return a pass or fail plus metrics.
- [ ] **A test clock:** an injectable clock in isolated profiles for fades, crossfades, startup budgets and cache TTLs, so time-based tests run fast and deterministically.
- [ ] **Stable UI test hooks:** consistent roles, `data-testid`s and accessible names on key controls, so `inspect_*` and the UI drivers stop relying on OCR or geometry.
- [ ] **Contract tests generated from the tool registry's JSON schemas**, so every tool's input and output are validated in CI, and schema drift between `mcp/server.js` and `automation.rs` is caught.
- [ ] **CI:** run the B items in the Phase 6 live job (offline record and replay cases gate; live-network cases stay informational).

## C. Headless remote server (held with the server-backed track until the user releases it)
- [ ] **A `burrata-daemon` with no UI or WebView,** serving the same API. Prerequisite: the Phase 7 crate split, which pulls the core out of the Tauri app crate.
- [ ] **A versioned API,** with an OpenAPI or JSON-schema export generated from the tool registry, so remote web or mobile clients can be generated.
- [ ] **Event streams** (SSE or WebSocket) for playback, queue, download, job and terminal playback events. This also serves the desktop UI and the testing in B.
- [ ] **Secure remote transport:** loopback stays the default. Remote uses TLS plus paired-device scoped tokens, or binds to a private network (Tailscale) only.
- [ ] **Output targets for a server:** a Snapcast or other network sink, or streaming to the client.
- [ ] **A unified durable job model** for downloads, imports, analysis and organizing: listable, resumable and cancellable over the API.

**Priority suggestion:**
- now (cheap, high leverage for debugging and tests): A1, A2 and A5, plus B1 (replay) and B5 (`wait_for`);
- with the downloads work: A4;
- after the crate split: C.

## D. More API and automation-surface improvements (Claude, 2026-12-01, user-requested)
- [ ] **One error model:** a typed `code`, `retryable`, `userMessage` and the diagnostics `operationId` on every tool error.
- [ ] **`dryRun: true` on every mutating call** (download, organize, playlist sync, retag, relink): return the exact planned changes.
- [ ] **Idempotency keys** on control and mutating calls; a retry never runs twice.
- [ ] **Async by default for long operations:** anything over about 1 s returns 202 plus `jobId`, with `get_job`, `cancel_job` and `wait_for`. No long synchronous calls through the MCP proxy.
- [ ] **A batch endpoint,** atomic where appropriate (queue and playlist edits).
- [ ] **`query_tracks(filter)`:** structured library queries (`localAvailability`, missing duration, provider, has acquisition, added before or after, and so on).
- [ ] **A change feed:** `library_changes` and `queue_changes(sinceRevision)`, with stable cursors and totals.
- [ ] **`resolve_any(urlOrId)`:** any provider reference → the Burrata entity plus its known cross-links.
- [ ] **`get_capabilities`:** providers, sign-ins, feature flags, limits and API version.
- [ ] **Caller identity and an audit log** for every mutating call (agent name, token scope, outcome).
- [ ] **A shadow or sandbox profile for agent tokens:** mutations go to a copy-on-write shadow, never to the user's library.
- [ ] **A structured UI snapshot:** a dump of the accessibility tree or view state (route, visible rows, menus, focus) instead of screenshots and OCR.
- [ ] **A `burrata-dev` helper CLI for agents (user: "8 is useful"):** single commands to download and verify the CI artifact, launch an isolated profile, run a harness case and collect the receipt.

**Strongest picks:** the error model, `dryRun`, async jobs, `query_tracks`, the audit log, and `burrata-dev`.

## E. Accepted by the user (2026-12-01): "I accept the suggestions above. add them to the plan."
**All of sections A–D are accepted.** In particular, the `burrata-dev` helper is defined as follows:
- [ ] **`burrata-dev` = a thin task layer over the existing scripts. It's not a new binary.** `scripts/dev/dev.mjs`, also reachable as `npm run dev:*`, with these subcommands:
  - `artifact <run-id>`: download and verify the SHA-256;
  - `profile`: an isolated profile plus private Weston and PulseAudio;
  - `harness <case>`;
  - `receipt`: a sanitized receipt into `.cache/evidence/`;
  - `check <files>`: a focused local test under a memory cap sized to `free -m` minus about 3 GB, with `MemorySwapMax=0`, falling back to CI below about 4 GB;
  - `ci <branch>`: one trigger per SHA (push or `--ref` dispatch), plus a `headSha` check.
  
  It encodes the agent rules in code, and replaces the ad-hoc `/tmp/burrata-*.sh` wrappers. Add a short runbook entry in `docs/ci-builds.md` pointing to it.
- **Also accepted, from the "other ideas" list:**
  - [ ] **A nightly golden corpus:** about 50 real tracks with expected outcomes (today's failures included), run against live providers; informational, to catch provider drift.
  - [ ] **Local rejection-reason statistics** (local only), to prioritize matcher fixes by real impact.
  - [ ] **Feature flags for risky acceptance-rule changes** (S1 and S2 of the playback spec), so they can be turned off without a release.
  - [ ] **A startup self-check for the library root:** detect a moved or vanished music folder or mass missing assets, and offer "Locate moved folder" right away.
  - [ ] **A one-click "report a problem" bundle:** sanitized diagnostics for recent operations, versions and settings, with no tokens.
  - [ ] **Performance budgets in CI** (startup, first search result, first audio), using the replay fixtures.
  - [ ] **Crash-safe state:** frequent queue and position persistence, plus a safe mode after a crashed launch.
  - [ ] **A canary or pre-release update channel** for the user's instance.

**User correction (2026-12-01):** "no need for the nightly test set, or pre-release channel, or feature flags at this point." **Drop** these three items from section E: the nightly golden corpus, the canary or pre-release update channel, and the feature flags for acceptance-rule changes. Don't record them as planned work. Keep the rest of E.

## F. Startup target (user, 2026-12-01): "ideally we want the app to open very fast, ~1s"
- [ ] **Target:** a usable window in **about 1 s warm** on the user's populated profile: first meaningful paint ≤ 0.5 s, interactive ≤ 1.0 s. Cold stays ≤ 2 s.
  - **Feasibility from the measurements** (empty profile, CI build 23321aa):
    - launch → interactive ≈ 1.40 s;
    - native setup is only 12–19 ms;
    - launch → automation endpoint ≈ 0.5 s (process plus WebKit start);
    - **page → interactive ≈ 0.77–0.86 s**, which is the bulk.
    
    So 1 s needs the frontend boot cut roughly in half. That's plausible, but unproven on a populated profile.
  - **Levers:**
    1. **Code-split** `App.svelte` and the heavy views (Search, Artist page, Library tables, Now Playing). Load only the shell and the last view first; lazy-load the rest.
    2. **Paint a cached shell immediately:** the last route, the queue and Now Playing restored from a small snapshot. Hydrate data after paint.
    3. **Defer everything non-essential until after interactive:** provider sign-in checks, catalog refreshes, enrichment, analysis, server staleness checks and discovery warm-ups.
    4. **Cheap first queries:** the first library page via the WAL reader pool, with no full-table work at boot.
    5. **Measure WebKit and process start** on the user's machine (the GTK/WebKit init share). Investigate preloading or pre-warming only if it dominates.
    6. **Bundle size and parse budget:** a JS size budget in CI.
  - **Measurement:** the existing startup spans plus frontend timing markers, on a populated-profile fixture.
    - Add a **CI performance budget** (accepted in E) once the target is met, so it can't regress.
    - Record the before and after on the user's real profile, using a read-only launch timing.
- Belongs to **Next item 4 (App speed)**, before the other app-speed items.
