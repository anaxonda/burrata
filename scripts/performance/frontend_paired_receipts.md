# Offline frontend startup and navigation comparison

Run this on normalized JSON receipts from approved private fixture captures.

```sh
python3 -B scripts/performance/frontend_paired_receipts.py plan.json baseline.json candidate.json > paired-report.json
python3 -B scripts/performance/frontend_paired_receipts.test.py
```

The checker reads the three files and emits JSON. It does not need a Burrata
process, package, browser, network connection, or profile. Keep the original
installer and automation receipts with the normalized inputs so the identities
and outcomes can be audited.

## Plan

The plan object contains:

- `version` set to `1`.
- `fixtureSha256` and `environmentSha256`, the SHA-256 digests of the synthetic
  fixture specification/seed and the normalized measurement environment. Hash
  the fixture recipe shared by both artifacts, including data and warmup rules.
  The environment recipe should describe the same host, engine, display,
  resource cap, launch policy and build configuration.
- `artifacts`, an object with a `baseline` and a `candidate` artifact.
  Each artifact has `sourceSha`, `runId`, `debArtifactId`, `debArtifactDigest`,
  `smokeArtifactId`, `smokeArtifactDigest`, `debSha256`, and `executableSha256`.
  Use the exact prepared source SHA, the IDs and archive digests for the DEB-only
  and Linux smoke evidence artifacts from that successful run, and the hashes
  of the verified DEB and extracted executable. IDs are positive integers.
  Digests are lowercase hex without the `sha256:` prefix.
- `pairs`, at least three ordered objects such as
  `{"id":"pair-1","first":"baseline"}`. Alternate the first role across pairs.
- `routePlan`, the ordered route attempts for each launch. Each has a unique
  `id`, a route case label in `route`, the exact expected completion
  `destination`, and `temperature` set to `cold` or `warm`. For example, a case
  named `playlist-forward` can expect a particular seeded playlist ID.
  Schedule one cold attempt first and one or more warm repeats per case.
  For a startup-only comparison, set `routePlan` to `[]` and set every
  launch's `navigation` to `[]`. The report then contains only startup metrics.
  Cold means the first scheduled visit for that case in a fresh fixture launch.
  A capture must avoid incidental visits from setup or other route cases if the
  test requires an untouched target cache. Record route preparation in the
  fixture recipe. Use synthetic or cached provider results for deterministic
  artist and release cases.

## Receipts

Each arm contains `version`, `role`, the same two identity digests, its own
`artifact` object and a `runs` array. Each launch carries:

- `pairId`, a unique fresh `profileId`, and `launchPosition` (1 or 2 within its
  pair). Give each freshly seeded profile a separate ID across both arms.
- `startupTimings` from `get_app_status` and optional
  `launchToInteractiveMs` from the isolated launcher.
- `navigation`, containing every planned step in order. Use the corresponding
  `stepId` and the returned automation completion object. Use `null` for a
  missing completion and retain failed statuses. Do not reconstruct missing
  timing marks. For example:

```json
{
  "stepId": "library-cold",
  "completion": {
    "status": "complete",
    "destination": "library",
    "navigationTimings": {
      "routeStartMs": 2300,
      "firstContentMs": 2375,
      "settledMs": 2410
    }
  }
}
```

The comparator rejects identity, profile-reuse and paired-schedule errors.
Route results enter the timing statistics only when complete, at the exact
destination, and equipped with finite ordered marks. A warm sample also needs
a prior successful visit to that route in the same launch. Outcome counts
retain exclusions. Startup metrics can be absent on one or both sides.

Each metric includes sample and missing counts, a median, and a range when
values exist. Navigation durations are relative to route start and are grouped
by route case and temperature. Paired deltas use candidate minus baseline on
matching launch pairs and route steps with valid values on both sides. An
absent marker contributes no value. A render opportunity is a scheduling
marker and does not establish compositor presentation.

The reviewed startup trace pair `c6cb8d5` to `7392987` can supply startup marks
once exact artifacts are approved. Both navigation arms need the existing
native navigation receipt contract, reviewed at `e385c41`, and the frontend
navigation marks. A build without the receipt contract produces
`missingTimings` outcomes. Use the same reviewed backend-capable base for both
arms before making navigation latency claims.
