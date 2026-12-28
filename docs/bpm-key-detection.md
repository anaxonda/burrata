# BPM, beat-grid and key detection (2026-12-18)

Pure-Rust detectors live in `crates/burrata-tempo` (no native dependency; desktop, server and Android share them).
Algorithms are implemented from published descriptions, no third-party code is ported: Ellis 2007 dynamic-programming beat
tracking, comb/autocorrelation tempogram with a log-Gaussian tempo prior, Gomez-style harmonic chroma with tuning estimation,
Krumhansl-Kessler / Temperley / Shaath key profiles. License: GPL-3.0-or-later (project license), no AGPL or NC material.

## Evaluation (mixed-genre reference set)

Harness: `cargo run --release -p burrata-tempo --features eval --example bpmkey_eval -- <cache-dir> [--quick]`
(not shipped). Inputs are 60 s excerpts (centre of the track) decoded to mono 22.05 kHz; features are cached in the cache dir
so reruns need no decoding. Reference data and file lists are kept privately and are not in the repository.

Reference set (counts only): 292 tracks, 9 coarse genres: pop 45, rock 45, latin/folk 45, other 45, jazz/blues/soul 33,
electronic 25, metal/punk 22, classical/score 16, hip-hop 16. BPM truth for 254 tracks: 128 from published Isophonics
beat annotations (pop/rock), 125 from file tags of unknown provenance (lower trust, counted separately). Key truth for 155
tracks: 124 Isophonics key annotations + 31 McGill Billboard tonics (pop/rock/soul/country). Thin: electronic key (9),
classical key (7). GTZAN, Ballroom and GiantSteps annotations are anonymous or not owned, so they could not be matched.

### BPM (Accuracy1 = within 4%, Accuracy2 = also half/double/3x allowed)

| set | old Acc1 | old answered | new Acc1 | new Acc2 |
|---|---|---|---|---|
| all (253) | 14.6% | 64 of 253 | 69.2% | 83.0% |
| beat-annotated (128) | 14.8% | 24 of 128 | 83.6% | 95.3% |
| tag truth (125) | 14.4% | 40 of 125 | 54.4% | 70.4% |

New by genre (Acc1 / Acc2): rock 82/94, pop 80/85, classical 80/80, hip-hop 75/88, jazz-blues-soul 74/93, metal-punk 71/81,
electronic 70/91, latin-folk 64/82, other (kids/anime/misc, tag truth) 36/58.
Octave errors among the new results: 13 half-time, 13 double-time of 253 (10 of the doubles in beat-annotated pop/rock).
Calibration of the new confidence (Acc1): 0.8-1.0 = 81%, 0.6-0.8 = 48%, below 0.6 = 8%. Estimates under 0.55 are not stored.
The old detector abstained on 75% of this set (it requires a very regular transient pattern); its numbers are on 60 s
excerpts and a simple 8 kHz resample, so treat the old figure as indicative.
Octave tie-break: double-time is chosen below 100 BPM when off-beat onsets reach 0.7 of on-beat onsets (swept 0.4-1.0;
differences were within noise on the quick subset). The "x / y BPM" display was removed: one value, alternative in tooltip.

### Key (MIREX weighted score: exact 1, fifth 0.5, relative 0.3, parallel 0.2)

| method | all (155) | exact | answered |
|---|---|---|---|
| LibKeyFinder 2.2.8, whole clip | 0.601 | 47% | 100% |
| shipped rule (3 of 5 windows agree) | 0.082 | 8% | 10% |
| **new chroma detector (chosen)** | **0.788** | **70%** | 100% |
| new + library ensemble | 0.788 | 70% | 100% |
| new + 2-of-5 window agreement | 0.726 | 66% | 90% (0.804 when answered) |

By genre (new): latin-folk 0.94, other 0.86, jazz/blues/soul 0.83, rock 0.79, classical 0.79, pop 0.73, electronic 0.53 (n=9).
Chosen: the pure-Rust chroma detector (profile blend, harmonic weight 0.6, bass weight 0.5). The ensemble added nothing, so
LibKeyFinder is no longer linked by the app (removes a C++/CMake build step; the crate remains only for the harness).
A pretrained key CNN via tract was not evaluated: no permissively licensed model was identified (Essentia models are
AGPL/CC-NC, madmom models CC BY-NC-SA). Revisit with a custom-trained model next release.
Acceptance: the whole-track key is accepted when at least 2 of 5 distributed windows agree with it (was 3 of 5).

## Resource usage (release build, x86 desktop, machine under load from other jobs)

| detector | CPU per minute of audio | peak RAM |
|---|---|---|
| old BPM (8 kHz envelope) | ~30 ms | streaming, ~1 MB |
| new tempo + beat grid | 135-190 ms | ~2 MB features + shared PCM |
| old key (LibKeyFinder) | not measured separately | 80 MB PCM (15 min) |
| new key | 60-70 ms | ~1 MB features + shared PCM |

Decoded PCM (22.05 kHz mono f32, up to 15 minutes, 80 MB) is now decoded ONCE for tempo and key; waveform/loudness decode
reuse is a follow-up. Estimated Android ARM cost 3-4x desktop (about 0.5-0.8 s per minute of audio, not measured on device);
analysis is batch/background only. Live beat phase is O(n) on the existing 10 ms envelope (no FFT, microseconds per update).

## Storage (no migration; forward compatible)

`provenance.bpmAnalysis` gains `bpm` (2 decimals), `confidence`, `octaveConfidence`, `relatedTempoAlternativeBpm`,
`tempoAmbiguity` and `beatGrid {version, firstBeatMs, beatsPerBar, downbeatOffsetMs, downbeatConfidence, beatCount,
sections[{startMs,bpm}]}`; `provenance.keyAnalysis` gains `camelot`. Key stays pitch class + mode ("Bbm"); display helper
`src/lib/key-display.ts` (Camelot default, Open Key, classic). Analysis version string: `burrata-media-analysis-v2-chroma-key-tempo-grid`.
Not done (next step, needs the DJ data-model work): per-audio-content grid store keyed by provider item id + audio variant
(never URL), per-beat arrays, phrase/section boundaries, energy curve, per-section key, cross-variant offset alignment,
and manual overrides stored separately and synced as a new record type.

## Fine levels and shifted versions (2026-12-28)

- **Fine levels** (`beat_levels.rs`, `beatGrid.levels {startMs, values}`): 45 values a second, one character each, attacks
  emphasised against the 4 s around them. Computed from the PCM of the beat analysis, on the same clock. Only the zoomed
  views draw them; the whole-song view keeps the coarse waveform. About 2.7 KB a minute. Streams keep them in the
  analysis record, files in the `beat_levels` table (library lists read the records). Older analyses have none and
  keep the coarse drawing until the song is analysed again.
- **Shifted versions** (`beat_reuse.rs`, table `beat_prints`): an analysed song keeps its onset curve (100 Hz, 4 bit,
  about 3 KB a minute, latest 1,500 songs). Another version of the same recording ID takes the beats over if five
  passages agree on one shift (within 10 s) and speed (within 1.2 %), and every part of the song is there at that place
  within 20 ms: overlapping windows of 10 s and of 3 s. Anything uncertain is analysed normally. Moves shorter than
  about 2 s are not seen. `ANALYZER_VERSION` changes invalidate the prints through `BEAT_METHOD`.

## Beat source for the UI (contract)

```
{ source: "grid" | "live", bpm, beatPhaseMs, beatsPerBar (4 unless detected), downbeatOffsetMs, confidence }
```
- grid: from `bpmAnalysis.beatGrid`: beat n at `firstBeatMs + n * 60000 / bpm` (per section), downbeat every `beatsPerBar`
  from `downbeatOffsetMs`; position comes from the engine playback clock plus output latency.
- live (streams/radio): `get_live_bpm` / live estimates now include `lastBeatAgoMs` (ms from the last beat to the end of the
  audible PCM window) and `beatPhaseConfidence`; the next beat is `capturedAt + period - lastBeatAgoMs + outputLatency`.
  Confidence falls on silence, speech and tempo changes. Desktop engine only today; the web player could use a WebAudio
  AnalyserNode with `fold_beat_phase` (exported from `burrata-tempo`); Android needs its own PCM tap.
