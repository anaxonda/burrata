# Security evidence for base 7196be47

FAIL means the release requirement lacks complete evidence. It does not imply a demonstrated vulnerability. Source paths in the table are relative to crates/ unless indicated. Existing test names alone do not count as executed tests.

| ID | Verdict | Commit | Evidence and outstanding work |
|---|---|---|---|
| 1 Routes | FAIL | — | burrata-daemon/src/remote_http.rs:998 checks device identity and browser origin/CSRF. burrata-service/src/events_http.rs:174 applies stream authentication. Existing events_require_a_bearer_token covers one router. No complete listener matrix or route-wide status test. |
| 2 Tools | FAIL | — | burrata-service/src/dispatch.rs:315–325 checks the principal, burrata-daemon/src/remote.rs:102,203–229 classifies commands and applies device rules. classification_of_the_registry and the two guest_policy_pins tests check policy declarations. Actual dispatch, cross-device isolation and path isolation remain uncertified. |
| 3 Exposure | FAIL | 09d63887 | burrata-daemon/src/lib.rs:62,180–190,1354 sets and tests daemon defaults. burrata-daemon/src/web.rs:131,621,3227 sets a five-minute owner code lifetime and tests redemption in codes_are_single_use_expire_and_lock. Guest invitations intentionally allow reuse. Desktop defaults and actual listener behavior remain unverified. |
| 4 Files | FAIL | — | burrata-daemon/src/web.rs:2672–2673 canonicalizes static paths. Existing static_paths_cannot_escape_the_root covers static files. Artwork, indexed track roots, browse and export confinement remain uncertified. |
| 5 Secrets | FAIL | — | burrata-daemon/src/remote.rs:450,1367 filters guest settings. burrata-service/src/device_sync/seal.rs:137,162 implements recipient sealing and only_the_recipient_can_open. No complete output, logging, backup or sync coverage. |
| 6 Resources | FAIL | 2d9abcb7, 7e680ed2 | burrata-daemon/src/remote_http.rs:520 and remote_http/budget.rs:24 enforce tool budgets. burrata-service/src/events_http.rs:127,242,332 limits streams. WebSocket size and lifetime behavior and coverage outside the tool gate remain unverified. |
| 7 Android | FAIL | 575bc27b | android-shell/gen/android/app/src/main/java/org/burrata/discovery/MainActivity.kt:50,242–400,459 registers the bridge. android-shell/scripts/test_bridge_contract.py pins 16 method names and source manifest declarations. Runtime origin enforcement, native command coverage and merged release manifest remain unverified. |

## Resource policy

Per remote state and guest device ID, allow four active tool calls and 60 admissions per ten-second fixed window, including at most ten commands marked Network. At most 1,024 IDs are tracked. Idle expired entries are reclaimed under pressure. Requests can consume budget before command permissions are evaluated. The limiter counts calls, not downstream provider operations. Each event router shares 32 scoped connections across SSE and WebSocket. Inbound WebSocket frames and messages are limited to 16 KiB for all subscribers. No sync wire fields changed.

## Backup and Android scope

burrata-engine/src/backup_archive.rs:481–487 writes a deflated ZIP with mode 0600 metadata. Treat it as unencrypted private data. backup_state.rs:6288–6292 filters credential-related keys and the test at 6965–7027 checks a provenance fixture. This does not certify every component.

MainActivity.kt:28–53,180–185,260–280 describes local daemon UI and paired HTTPS navigation. Navigation behavior alone cannot establish which frames can call the bridge. AndroidManifest.xml:29–59 exports MainActivity for launcher, TV launcher and text sharing. ProviderLoginActivity, PlaybackService and FileProvider are private. The provider allows individual URI grants.

## Verification

Four service tests passed (guest_stream_capacity_returns_when_body_drops, only_the_recipient_can_open, scope_counts_are_pinned, bundled_catalog_loads_with_unique_names). Seven daemon tests passed, including the defaults, code lifecycle, classification, both guest policy snapshots, guest settings projection and guest budget. Both changed crates appeared in the daemon compilation log. Both Android declaration checks passed. An isolated copy of the budget test failed as expected when the network allowance was changed from ten to eleven. The pre-change stream run waited on the shared Cargo lock until the source changed, so no baseline failure was observed. No network listeners were started here.

Reproduce the focused offline checks from the repository root.

```bash
mkdir -p .cache/tmp
export CARGO_TARGET_DIR=/home/loki/projects/burrata-int/src-tauri/target TMPDIR=$PWD/.cache/tmp
export CARGO_NET_OFFLINE=true BURRATA_PRUNE=0 RUSTC_WRAPPER=/usr/bin/env
touch crates/burrata-daemon/src/{lib.rs,remote_http.rs,remote_http/budget.rs} crates/burrata-service/src/events_http.rs
scripts/dev/heavy cargo test --locked -p burrata-daemon --lib -- daemon_defaults_to_loopback guest_budget_isolated codes_are_single_use classification_of_the_registry guest_policy_pins guest_settings_keep
scripts/dev/heavy cargo test --locked -p burrata-service --lib -- guest_stream_capacity only_the_recipient_can_open scope_counts_are_pinned bundled_catalog_loads_with_unique_names
scripts/dev/heavy python3 android-shell/scripts/test_bridge_contract.py
```

On a host with loopback binding enabled, run the existing authenticated WebSocket smoke test after the above environment setup.

```bash
scripts/dev/heavy cargo test --locked -p burrata-service --lib websocket_streams_text_frames_after_authenticated_upgrade
```

SECURITY SIGN-OFF: NO
