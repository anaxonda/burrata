# Live matching regression corpus

Real request/candidate pairs captured from the running app. They cover many
genres, the UI entry points that start playback, and both cold and warm plays.
The pairs are judged conservatively and frozen as offline fixtures that replay
the production `recording_match` policy.

| File | What it is |
|---|---|
| `raw-<date>.json` | Sanitised output of one live collection run. Each sampled track has a cold play, a warm replay, and the top YouTube search candidates with their read-only shared assessment. |
| `raw-<date>.plan.json` | The sampled track list for that run: entry point, provider, genre and label. |
| `corpus-v1.json` | Judged, frozen cases. These are the regression fixtures. |
| `corpus-v1.live-stats.json` | Per-track live outcome table used for the pass/fail rates: cold/warm outcome, first-audio ms, whether a verified source existed, failure category, legacy flag. |

## Running

```sh
# Offline replay (no app needed). Exits 1 on any difference.
CARGO_TARGET_DIR=src-tauri/target cargo run --locked \
  --manifest-path scripts/heldout-matching/Cargo.toml --bin corpus
# CORPUS_VERBOSE=1 also prints passing cells. scripts/check_playback_matching.py runs it too.

# Re-collect against the running app. The run plays at volume 0 and is read-only.
node scripts/matching-corpus/collect.mjs --help         # options; contacts nothing
node scripts/matching-corpus/collect.mjs                # builds a plan, then plays it
node scripts/matching-corpus/collect.mjs --plan-only    # only sample tracks
node scripts/matching-corpus/collect.mjs --plan P.json --out R.json   # replay a fixed plan (resumable)
# Without --out the raw run goes to $TMPDIR/burrata-matching-corpus/raw-<date>.json.
# Pass --out docs/fixtures/matching-corpus/raw-<date>.json to refresh the fixtures.

# Judge a raw run into fixtures, and print the live table.
node scripts/matching-corpus/judge.mjs docs/fixtures/matching-corpus/raw-<date>.json --stats
```

The seed queries and per-provider sample sizes are in
`scripts/matching-corpus/seeds.json`. Manual verdicts are in
`scripts/matching-corpus/overrides.json`. These cover the known cases and the
reviewed ambiguities, and they take precedence over the automatic rules.

The collector never downloads, saves, imports, edits metadata, creates
playlists or changes settings. It plays, pauses and reads, and backs off on
`RATE_LIMITED`.

It sanitises everything it records:
- local paths become `<local-path>`;
- Subsonic and Jellyfin IDs become `provider:sha-<16 hex>`;
- signed stream query strings are removed;
- token, cookie, header, artwork and format fields are dropped.

## Case format (`corpus-v1.json`)

```jsonc
{
  "fixtureId": "burrata.matching-corpus.v1",
  "cases": [{
    "id": "<request label slug>--<candidate id>",
    "genre": "jazz",                    // seed genre, or null for library, playlist and history rows
    "entryPoint": "search:musicbrainz", // library:<provider> | playlist | history | spotify:album | release:musicbrainz | search:<source>
    "requestProvider": "musicbrainz",
    "legacy": false,                    // true for import / lastfm / beatport rows
    "live": { "cold": "played", "warm": "played", "coldFirstAudioMs": 5200,
              "warmFirstAudioMs": 600, "verifiedSourceBeforeFirstPlay": false },
    "origin": "played",                 // played = the app's chosen source; search = another search row
    "polarity": "positive",             // or "negative"
    "groundTruth": "sameRecording",     // see below
    "evidence": ["topicSameAlbumTitleArtistRuntime"],
    "expected": {
      "Search":   { "Balanced": "pass",   "Flexible": "pass" },
      "Resolved": { "Exact": "any", "Balanced": "accept", "Flexible": "accept" }
    },
    "knownFailure": "optional: documented open gap; differences print XFAIL",
    "liveVerdict": { "action": "accept", "relationship": "exact", "level": "flexible" },
    "request":   { /* sanitised Track overlay */ },
    "candidate": { /* Candidate overlay: title, uploader, duration, sourceMetadata */ },
    "flexibleOptions": { /* optional FlexibleMatchingOptions; defaults otherwise */ }
  }]
}
```

Expectation values:
- `accept`: the Resolved action is `Accept`.
- `reject`: the Resolved action is anything else (Enrich, Inspect or Reject), so the candidate is not played.
- `pass`: Search admits the candidate (Inspect or Accept).
- `block`: Search rejects the candidate.
- `any`: not checked.

`Balanced` is the app's **Strict** mode.

Ground-truth labels:
- Positive: `sameRecording`.
- Negative:
  - `livePerformance`
  - `cover` (includes karaoke, tribute, piano, music-box and similar uploads)
  - `otherMix` (remix, sped-up or slowed, bootleg)
  - `instrumental`
  - `notTheRecording` (reaction, tutorial, full album, loop)
  - `differentArtist`
  - `differentVersion` (manual only)

## Judging rules

Ground truth never comes from the matcher's own verdict.

**Positive.** A pair is positive only with one of these:
- **ISRC agreement** between the request and the candidate.
- **Topic channel, same album, title, artist and runtime.** The candidate is a YouTube `<Artist> - Topic` upload whose generated metadata matches the request:
  - same album and title;
  - at least one requested performer among its artists;
  - runtime within 2 s.

  Only played candidates are used. Search rows lack the generated album, so they are never judged positive.

**Negative.** A pair is negative with one of these:
- **Caption marker.** The candidate's caption carries a performance, cover or mix marker that the request's title, version and album do not. Live or remix requests are therefore never contrasted on that same axis.
- **Disjoint Topic artists.** The candidate is a Topic upload with the same title, and its credited artists share no word with the requested credits. This applies to Latin-script names only, so transliterations are not mislabelled.

At most two negatives are taken per request.

**Unjudged.** Everything else stays unjudged and is not frozen. That includes:
- uploads that are plausible but unproven;
- pinned self-sources (for example a YouTube row playing itself);
- ambiguous editions.

The live table still counts these rows.

**Live play outcome**, as used for pass/fail rates:
- `played`: audio started within 45 s.
- `failed`: the resolver reported a failure category.
- `timeout:<status>`: neither of the above.

"Cold" is the first play in this run. `verifiedSourceBeforeFirstPlay` records whether a verified source mapping already existed from earlier use. "Warm" is the immediate replay.

## Live settings caveat

The live run used the app's own settings: Flexible level, with other
performances allowed. The `liveVerdict` of a case reflects those options. The
offline expectations use the default Flexible options unless a case carries
`flexibleOptions` (500 Miles does).

## Limitations

- The offline runner calls `recording_match::assess_with_options` with the default Flexible options. It does not run:
  - alias context (`recording_match_context`);
  - the `playback_match` projections (Spotify movement, Discogs barcode, role context);
  - pipeline ordering, budgets or post-extraction checks.

  A case the app accepted only through those layers can therefore differ offline. Such cases are listed with `knownFailure` and the reason.
- These are not population accuracy estimates. The sample is chosen for breadth.
