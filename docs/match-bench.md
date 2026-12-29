# Matching speed lab

Branch experiment based on b22b109a7. There are no measurements from this branch yet. Use the same executable and environment for a complete comparison.

## Running on Linux

The branch's daemon web smoke job tests the feature and uploads `match-bench-linux`. For timing, prefer `match-bench-linux-optimized` from a non-publishing Linux workflow dispatch with the workflow branch and source_ref both set to `claude-speed-lab`. The example requires the opt-in `match-bench` Cargo feature. The optimized job builds it after archiving the daemon, outside the packaging directory. The packager's two executable inputs remain unchanged.

Extract the artifact in a private directory with yt-dlp and ffmpeg on PATH. Use an untracked local JSON array in playback order. Each object requires `artist`, `title` and integer `seconds`. Optional strings are `version`, `album`, `isrc`, `recording` and `release` (the last two are MusicBrainz IDs). For album fallback include the album and both IDs. Set `expected` to a complete array of acceptable provider-prefixed candidate IDs, or an empty array for a no-match control. Omit it when unlabelled. Include repeats at various distances to test expiry. Use a held-out list and check changed song numbers blind. Keep inputs and outputs private.

Online modes send song details to providers. AI also sends song and upload details to the configured service and can cost money. Start without AI.

```sh
chmod +x ./match-bench
export BURRATA_NATIVE_YOUTUBE_SEARCH=0 BURRATA_DIRECT_YOUTUBE=0 BURRATA_BANDCAMP_PLAYBACK=0
./match-bench record songs.json cold.json --gap-ms 3000 --budget-usd 0
./match-bench replay cold.json comparison
./match-bench live songs.json comparison.json validation --gap-ms 3000 --budget-usd 0
```

Use fresh output names. To exercise Bandcamp in an authorized online run, enable it at runtime. Record and live must use the same feature flags. With AI, set `MATCH_ENDPOINT` to the trusted HTTPS base URL for your existing credential, and set `MATCH_LUNA` and `MATCH_SOL` to the service's model identifiers. The key comes only from Burrata's lyrics_translation OS credential. No profile path or key argument is accepted.

```sh
./match-bench record songs.json paid.json --budget-usd 1 --reserve-usd 0.01
./match-bench replay paid.json paid-comparison
./match-bench live songs.json paid-comparison.json paid-validation --budget-usd 1 --reserve-usd 0.01
```

Each command has its own budget. Set the reservation to a verified upper bound for one request including output tokens. The example allows up to 100 attempts per invocation. The client reserves before sending, without refunds. It cannot enforce a billing ceiling if the service charges more. JSON and Markdown use historical estimates of $0.00008 for Luna and $0.0018 for Sol. Recording fills additional branches, including both models, so its total spend can exceed the baseline row. Count funded Ask samples in the cassette for recording cost. Unfunded attempts invalidate affected variants.

## What the experiment measures

- Fresh temporary SQLite store per trial. No player, sound device or persistent music library. First audio means the first two PCM bytes from a bounded ffmpeg pipe. Startup measures the temporary playback settings read. It excludes app startup, device initialization and buffering. Decoder failures count as refusals. Linux CPU includes the process and reaped helpers up to the decision.
- The baseline is the lab's streaming subset. It uses the production preferred-source race and AI timing arbitration, acquisition, gate, ranking, verification, AI checks and prompt, release lookup, album discovery and stream validation. It does not call the complete desktop resolve_serial path. Monochrome is preferred. The serial fallback order is YouTube, SoundCloud, Bandcamp. The cap is 30 seconds with 8 seconds reserved for opening after album discovery.
- Recording runs this once, then completes pending work and fills additional pages, candidates, probes, decoder starts and model calls. A gap separates trials. The runner stops on a surfaced challenge or rate limit. Internal retries and errors swallowed by provider helpers are invisible. Counts are resolver operations, including probes and decoder fetches. One operation can trigger multiple HTTP requests. The comparison excludes additional cassette filling.
- The tape contains numeric fingerprints, stage identities, elapsed microseconds and typed results including ranked candidates and precomputed gate decisions. Treat hashes as pseudonymous. Raw metadata, account names, prompts, responses, cookies, URLs, media and keys stay out. Replay runs the races in a time-only paused Tokio runtime. It has no online adapter. New queries, new upload lists and unrecorded extractions invalidate a trial. Review missing keys and baseline drift before drawing conclusions. New identity rules require another recording.
- Slow doubles external durations and stalls Monochrome for 60 seconds. This models latency without reproducing changes in provider answers, throttling or CPU contention. Timeouts can leave work running. Live rotates baseline and up to three cold challengers for each song with fresh stores and runtimes. OS caches, process-wide provider state and remote caches may persist.
- The JSON includes the measured baseline, one-based changed and wrong song numbers, missing keys and per-song timings. A change includes a transition to or from refusal. The Markdown shows totals and paired savings. Check drift against the measured baseline, including any source difference and time error above 5%. The greedy search evaluates individual switches, combined seeds and successive neighbours. Complete cold runs rank by fewer labelled errors, more plays, lower total wait across both profiles, fewer paid calls, then fewer requests. Unknown correctness is reported separately. Tied variants may be equivalent on this list.
- Options are internal. Lookup 0 blocks, 1 overlaps, 2 defers until needed. Speculation 1 or 2 overlaps opening with release research and shares extraction with AI. Two also starts the runner-up. Model 0 uses Sol, 1 Luna, 2 Luna then Sol on no viable pick. A null ask delay uses the first empty gate and ten-second backstop. The labels experiment repeats fitness with two benign suffixes removed within two seconds. The 401 switch skips subsequent Monochrome pages after a surfaced 401. Limits apply to each provider search. Startup rescue, connected libraries, scheduled AI, alias research, full native split extraction and authentication refresh loops are outside this subset.
- Look-ahead subtracts available playback time from eligible preparation, leaving decoder startup. This is an optimistic projection without scheduling contention. TTLs compare exact repeats against prior verified source IDs or refusals. Direct transport is tested on verified YouTube repeats using Burrata's direct helper, which can prefer Opus over AAC. No URL is reused. These queue projections are excluded from live cold selection.

## Hypotheses

The 500 ms album cap should help the longest refusals. For cold plays test 800 ms hedging, overlapping release research and one shared extraction with a 500 ms preferred grace. Watch duplicate calls and verified sources displaced by AI. Verified warm repeats may save more than a model switch. The earlier speed report is a hypothesis source only.
