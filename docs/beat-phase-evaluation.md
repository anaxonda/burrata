# Beat timing replay

Use scripts/dev/heavy for each command with offline Cargo and the tempo-only target
`$PWD/.cache/target-tempo`. Keep this target under 1 GB.
Generate JSONL with `python3 scripts/phase/material.py CACHE`. Pipe it into
`cargo run -p burrata-tempo --example phase_eval -- CACHE` (dev opt-level 2).
Run `node scripts/phase/score.mjs MATERIAL OUTPUT 0` for development, 1 for
holdout. Use the corresponding revision of tempo-lock.ts when replaying results.

70 of 92 PCM files matched Beatles beat annotations by normalized title.
These are middle excerpts, nominally 60 s, from search results. Recording
identity and correspondence to the annotated master are uncertain. Odd IDs
(33) are held out. No matching Queen, Carole King or Zweieck audio.
The synthetic holdout uses different tempos, attack frequencies and start
positions, but shares the rhythm generators. The drift case repeats the
same 118–122 ramp. All include a six-second break.

Offsets below in ms are added to annotations after subtracting the nominal
excerpt start. Each maximizes summed smoothed positive RMS changes within
±2 s, independent of tracker output. Whole-beat ambiguity, different takes
and speed differences remain. Treat aligned scores as diagnostic only.

    r001=390 r008=740 r009=-685 r005=-220 r000=5 r010=-25 r004=205
    r003=870 r006=-610 r052=-70 r058=0 r040=-1670 r066=155 r035=-10
    r034=-1315 r036=-935 r042=-1000 r056=285 r057=70 r031=-40 r060=-755
    r068=-1790 r051=-520 r090=-1305 r070=20 r074=385 r082=-375 r086=-285
    r088=1970 r083=-1805 r079=915 r084=-260 r075=-335 r085=985 r078=50
    r080=-675 r077=1815 r076=50 r125=85 r123=145 r139=1095 r120=-735
    r137=135 r140=185 r115=-595 r129=135 r149=980 r133=100 r142=145
    r146=-1780 r131=920 r169=-930 r180=-550 r181=1370 r175=340 r172=-1845
    r168=-250 r170=-1595 r167=-155 r162=-1800 r164=-320 r174=1900 r179=1755
    r161=1375 r193=330 r203=-1855 r197=1095 r201=490 r199=1270 r194=-1525

The idealized replay starts empty and polls every six seconds, including
warm-up and abstentions, without IPC, rendering or analysis latency. It
applies the actual UI lock and free-runs through silence. F is pooled
one-to-one matching within 70 ms. Error samples every 20 ms compare
interpolated beat counts modulo one local reference period. Bias is signed
mean (positive late). Offbeat means over 0.4 cycles from the reference.
Jumps exceed 0.12 cycles in 5 ms. Lock time is time to a pulse source,
censored at excerpt length, also used for unavailable time. Grid is scored
as returned, without persistence gates. Local tempo within 4% includes
missing time as misses. Octave allows half and double.

The older live_bpm_eval Acc1 counts four equally weighted 12 s windows at
20/40/60/80% of possible starts per eligible BPM-labelled track (at least
24 s). It checks the primary BPM against one track label within 4%, including
abstentions as misses. Its Acc2 also accepts thirds and triples.

## PCM boundary

playback.rs requests capture_pcm on a blocking worker. Native output
push_tap_sample stamps consumed samples. Only the trailing 12 s are exposed
for all three sources. Additional readable future PCM beyond consumption
is 0 s for local, streamed and radio playback. At 48 kHz stereo, 64 full
4096-sample decoder blocks could hold 2.73 s, with no guaranteed fill or
non-consuming access. Startup reserve is transient. Stream Preview exposes
bins and grid, no raw samples. Local files could be decoded separately.
At physical delay D the consumed edge is nominally D seconds ahead of
hearing, less tap batching and delivery time. No guaranteed radio lead.

The native playback position already subtracts extra_latency_seconds.
Linux system-delay parsing and microphone calibration remove that component
from the residual delay. App computes visualDelayMs from the device record
and beat adjustment. NowPlayingView passes absolutePosition unchanged.
Both beat views evaluate song time minus visualDelayMs once. Live windows
now carry the unadjusted consumed end timestamp, so neither response time
nor the already-compensated buffer becomes a second anchor correction.
Older responses fall back to the song clock at receipt. These are source
and deterministic checks, not measurements of physical speaker latency.

## Tracker comparison

At revision 789ba3dd pass energy or mel after CACHE. Both use stable_tempo
as the octave and confidence gate, searching ±4 BPM at 0.5 BPM resolution.
Each 100 ms, compute the local Fourier phase on the preceding 3 seconds
with a half Hann taper. Sum complex extrapolated kernels with the matching
right half and read phase and local frequency at the consumed edge.
This is a PLP-style approximation with six-second total kernel support.
The mel path uses 40 triangular filters and rectified log magnitude change
against the previous frame’s three-band neighbourhood maximum.
The 2000 ms lead experiment (last score argument) advances poll availability
relative to hearing by the device delay, keeping the same PCM and timestamps.
This is simulated, with no read beyond consumption.

## Decision

**Hold merge under the requested acceptance criteria.** The clearer live
pulse and the confidence fixes are measurable, but weak live bias remains
+31 ms, weak whole-grid F falls from 70.6 to 67.3, and the original
swing F falls slightly. The verified real live median improves to 77 ms,
but p90 increases from 203 to 216 ms. Exact primary tempo does not improve
on the shared steady groups. Stronger octave selection remains unresolved.

| Item | Status | Commit | Regression or measurement |
|---|---|---|---|
| 1 Baseline | FIXED | e0c30e2b, 789ba3dd | Two replays below, with original and aligned scores |
| 2 Live tracker | FIXED | ee550550, 52be7872 | Pickup rejection, steady clicks, drift, CPU |
| 3 Grid | FIXED | 6acecce7, abb0ba51 | FFT lead, dynamic positions, contrast and uncertain bars |
| 4 Display | FIXED | 402bfc05, 52be7872, caba20e4 | Paused clock, delayed response, one residual correction, no repeated crossing |
| 5 Acceptance | NOT FIXED | — | Per-group timing and F criteria above |
| Weak/no drums | FIXED | b8b77645, caba20e4, abb0ba51 | One harmonic experiment, abstention sweep, common clips |

The harmonic experiment is evaluator-only. It takes a five-frame temporal
median in the lower log-mel bands, weights bass changes twice, and mixes
the normalized result with the onset envelope using squared peak
autocorrelation per window. Clear live F reached 84.8 but weak F declined
from 62.4 to 61.7 before the new confidence gate. CPU was 1.27–1.80%
on the synthetic groups. The shipped path does no extra FFT.

On the other agent's existing tables, BeatNet with comb scores 92.6 and
44.2 live F on clear and weak clips respectively, with zero false pulses
per minute on the pulse-free clips. Beat This small scores 95.9 and 73.0
whole F with 4.5 false pulses/min. No models were run here. The shared
live modes simulate 0, 0.5, 1 and 2 s available through output delay.

The final live gate requires a usable phase and at least 0.08 concentration
to start a lock. The sweep below filtered incoming polls before the final
phase check was changed, hence small differences from the final run.
An existing lock continues through silence. Pure no-pulse clips test
abstention from startup, not transitions from an existing lock.
For the grid, 0.80 alone would hide 10 verified songs. Instead compare
mean spectral flux in the four frames either side of beat boundaries
to the interval mean. Scale confidence linearly from zero at no excess
to full at 25% excess. Display at 0.60 or above. This preserves 44/44
verified grids and suppresses all six pulse-free clips and all four
rubato clips. One weak synthetic grid is absent. The old grid at the
existing 0.55 publication floor also excludes one weak clip. The
contrast adjustment requires reanalysis for previously cached grids.
Below 0.5 downbeat confidence or without a bar anchor, omit bar numbering
and accents. This does not repair the downbeat classifier. Live bar phase
is arbitrary, so live beats receive no downbeat accent.

On 40 repeated 12 s windows of sparse 48 kHz stereo, six-second cadence,
Linux at 100 ticks/s, baseline used 866 ticks or 3.61% of a core.
The final phase_cost run used 65 ticks or 0.27%. Clearing subnormal tails
was important on this workload. This is a stress fixture, not a general
speedup estimate. Timings vary with machine load.

### Verification and handoff

The new pickup and early-grid tests failed on baseline. The weak-ripple
test initially returned confidence 1. The rewind, delayed-clock, bar and
abstention tests failed before their corresponding changes. The new clock
class was absent in the original run. The timestamp accessor was new,
so its engine regression could only run after implementation. The strong
trend case was added alongside its fix and was not individually reverted.
CPU is checked by benchmark rather than a machine-dependent assertion.

Final focused runs passed 11 tempo tests with one benchmark ignored and
33 frontend tests. All three edited Svelte consumers parsed. The earlier
engine run passed 16 tests before the final integration merge. The merge
preserves both the song-position accessor and the callback-time accessor.
The orchestrator should rerun the following on its engine build target
after merging. The tempo-only worktree must not build the engine.

```sh
scripts/dev/heavy cargo test --locked -p burrata-engine --lib -- live_bpm::tests pcm_tap::tests::capture_pcm_returns_only_the_requested_latest_generation_window pcm_tap::tests::positioned_pcm_window_maps_capture_to_source_time_and_resets_on_discontinuity --test-threads=1
```

## Original held-out replay

F, offbeat, unavailable and tempo columns are percentages. Phase figures
are milliseconds. Jumps are per minute. Lock is seconds. This table uses
the unfiltered grid returned by the analyzer. The shared comparison below
includes the final display confidence gate.

| Set | System | n | F | med | p90 | bias | off | jumps | lock | unavailable | exact | octave |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| live Beatles | baseline | 33 | 19.6 | 122.3 | 217.0 | 1.1 | 19.3 | 0.3 | 26.5 | 44.4 | 41.3 | 45.9 |
| live Beatles | energy | 33 | 21.8 | 108.4 | 226.9 | 10.0 | 17.1 | 0.4 | 26.5 | 44.4 | 40.0 | 44.2 |
| live Beatles | mel | 33 | 20.5 | 122.5 | 238.8 | 13.3 | 22.4 | 0.5 | 26.5 | 44.4 | 39.7 | 43.2 |
| live Beatles | lead | 33 | 20.4 | 118.7 | 216.0 | 2.9 | 19.2 | 0.2 | 25.0 | 41.8 | 43.4 | 48.2 |
| live Beatles | final | 33 | 23.8 | 96.9 | 213.2 | -1.5 | 13.1 | 0.0 | 26.5 | 44.4 | 42.3 | 46.7 |
| live Beatles | finallead | 33 | 24.7 | 96.0 | 214.3 | -1.5 | 14.1 | 0.0 | 25.0 | 41.8 | 44.3 | 49.1 |
| live Beatles aligned | baseline | 33 | 25.2 | 99.2 | 204.7 | 11.4 | 11.8 | 0.3 | 26.5 | 44.4 | 41.5 | 46.0 |
| live Beatles aligned | energy | 33 | 25.0 | 100.9 | 218.9 | -10.5 | 15.3 | 0.4 | 26.5 | 44.4 | 40.0 | 44.3 |
| live Beatles aligned | mel | 33 | 18.5 | 118.4 | 213.7 | 2.9 | 16.7 | 0.5 | 26.5 | 44.4 | 39.9 | 43.2 |
| live Beatles aligned | lead | 33 | 27.9 | 93.4 | 201.3 | 10.5 | 10.5 | 0.2 | 25.0 | 41.8 | 43.6 | 48.4 |
| live Beatles aligned | final | 33 | 31.3 | 79.9 | 197.9 | -2.2 | 13.7 | 0.0 | 26.5 | 44.4 | 42.3 | 46.8 |
| live Beatles aligned | finallead | 33 | 33.8 | 76.4 | 198.4 | -3.5 | 13.6 | 0.0 | 25.0 | 41.8 | 44.5 | 49.3 |
| grid Beatles | baseline | 33 | 45.0 | 87.7 | 208.9 | 2.3 | 11.4 | 0.0 | 0.0 | 0.0 | 62.2 | 68.5 |
| grid Beatles | final | 33 | 45.3 | 87.0 | 212.0 | 6.0 | 11.2 | 0.0 | 0.0 | 0.0 | 62.2 | 68.5 |
| grid Beatles aligned | baseline | 33 | 70.3 | 34.7 | 235.0 | -1.7 | 12.8 | 0.0 | 0.0 | 0.0 | 62.0 | 68.1 |
| grid Beatles aligned | final | 33 | 71.4 | 30.4 | 236.6 | -2.1 | 13.1 | 0.0 | 0.0 | 0.0 | 62.0 | 68.1 |
| live swing | baseline | 5 | 84.6 | 4.0 | 40.1 | 4.5 | 2.5 | 0.2 | 12.0 | 20.0 | 70.3 | 80.3 |
| live swing | energy | 5 | 42.8 | 79.8 | 149.5 | -67.2 | 2.5 | 0.4 | 12.0 | 20.0 | 67.4 | 77.4 |
| live swing | mel | 5 | 40.9 | 75.5 | 147.4 | -73.2 | 6.4 | 1.0 | 12.0 | 20.0 | 67.7 | 77.6 |
| live swing | lead | 5 | 86.5 | 4.9 | 38.1 | 4.9 | 2.4 | 0.2 | 10.0 | 16.7 | 73.4 | 83.6 |
| live swing | final | 5 | 84.2 | 4.7 | 47.1 | 0.7 | 2.6 | 0.0 | 12.0 | 20.0 | 69.2 | 79.2 |
| live swing | finallead | 5 | 86.4 | 3.8 | 36.9 | 1.0 | 2.5 | 0.0 | 10.0 | 16.7 | 73.2 | 83.2 |
| grid swing | baseline | 5 | 100.0 | 7.9 | 9.7 | -7.1 | 0.0 | 0.0 | 0.0 | 0.0 | 99.4 | 99.4 |
| grid swing | final | 5 | 100.0 | 1.1 | 3.7 | -0.1 | 0.0 | 0.0 | 0.0 | 0.0 | 99.4 | 99.4 |
| live soft | baseline | 5 | 84.6 | 41.4 | 51.3 | 36.2 | 2.5 | 0.2 | 12.0 | 20.0 | 70.3 | 80.3 |
| live soft | energy | 5 | 38.3 | 77.7 | 116.0 | 59.2 | 2.5 | 0.2 | 12.0 | 20.0 | 67.8 | 77.7 |
| live soft | mel | 5 | 6.3 | 149.2 | 238.4 | 83.8 | 41.2 | 1.2 | 12.0 | 20.0 | 67.6 | 77.5 |
| live soft | lead | 5 | 86.5 | 41.4 | 51.0 | 36.5 | 2.4 | 0.2 | 10.0 | 16.7 | 73.4 | 83.6 |
| live soft | final | 5 | 84.2 | 18.2 | 47.6 | 15.6 | 2.6 | 0.0 | 12.0 | 20.0 | 69.5 | 79.5 |
| live soft | finallead | 5 | 86.4 | 18.2 | 39.2 | 15.6 | 2.5 | 0.0 | 10.0 | 16.7 | 73.1 | 83.0 |
| grid soft | baseline | 5 | 99.8 | 4.6 | 9.0 | -4.8 | 0.0 | 0.0 | 0.0 | 0.0 | 99.3 | 99.3 |
| grid soft | final | 5 | 99.8 | 2.9 | 6.6 | 2.2 | 0.0 | 0.0 | 0.0 | 0.0 | 99.3 | 99.3 |
| live sync | baseline | 5 | 67.7 | 39.6 | 167.0 | -11.5 | 12.1 | 0.0 | 12.0 | 20.0 | 32.0 | 80.3 |
| live sync | energy | 5 | 16.1 | 137.7 | 274.9 | -31.3 | 25.0 | 1.0 | 12.0 | 20.0 | 26.2 | 71.2 |
| live sync | mel | 5 | 20.1 | 117.7 | 252.4 | 10.7 | 21.0 | 0.8 | 12.0 | 20.0 | 29.3 | 76.5 |
| live sync | lead | 5 | 69.5 | 39.4 | 166.8 | -11.2 | 12.1 | 0.0 | 10.0 | 16.7 | 33.3 | 83.6 |
| live sync | final | 5 | 67.7 | 33.6 | 166.8 | -0.2 | 12.0 | 0.0 | 12.0 | 20.0 | 32.0 | 80.3 |
| live sync | finallead | 5 | 69.5 | 34.0 | 166.8 | 0.6 | 12.0 | 0.0 | 10.0 | 16.7 | 33.3 | 83.6 |
| grid sync | baseline | 5 | 67.0 | 9.5 | 139.5 | -2.6 | 8.0 | 0.0 | 0.0 | 0.0 | 54.9 | 93.5 |
| grid sync | final | 5 | 67.0 | 8.1 | 139.5 | 1.6 | 8.0 | 0.0 | 0.0 | 0.0 | 54.9 | 93.4 |
| live drift | baseline | 1 | 14.8 | 124.8 | 171.0 | 118.9 | 0.7 | 1.0 | 12.0 | 20.0 | 75.7 | 75.7 |
| live drift | energy | 1 | 32.4 | 101.8 | 137.3 | 83.9 | 0.0 | 2.0 | 12.0 | 20.0 | 77.2 | 77.2 |
| live drift | mel | 1 | 18.7 | 121.4 | 211.2 | 74.9 | 14.3 | 1.0 | 12.0 | 20.0 | 76.2 | 76.2 |
| live drift | lead | 1 | 20.9 | 107.9 | 155.3 | 104.9 | 0.7 | 0.0 | 10.0 | 16.7 | 79.7 | 79.7 |
| live drift | final | 1 | 88.9 | 10.2 | 20.9 | 10.1 | 0.0 | 0.0 | 12.0 | 20.0 | 78.7 | 78.7 |
| live drift | finallead | 1 | 90.9 | 6.3 | 14.1 | 6.8 | 0.0 | 0.0 | 10.0 | 16.7 | 83.6 | 83.6 |
| grid drift | baseline | 1 | 100.0 | 7.6 | 8.7 | -6.8 | 0.0 | 0.0 | 0.0 | 0.0 | 100.0 | 100.0 |
| grid drift | final | 1 | 100.0 | 0.8 | 2.4 | 0.2 | 0.0 | 0.0 | 0.0 | 0.0 | 100.0 | 100.0 |

Energy and mel are the two PLP experiments. Lead and finallead are the
original fold and the final lock with a simulated two-second device delay.
Neither PLP variant was retained in production. Both lost substantial
swing, soft and syncopated F despite some drift gains. A fallback to the
old fold on diffuse windows also lost aligned development F and was dropped.
The final tracker searches ±1.6% around the stable tempo over eight
seconds and finds the strongest narrow circular peak. It accounts for the
energy rise and truncated frame, projects strong tempo changes forward
and slews on song time. The existing dynamic grid already followed drift.
The 7 ms grid correction improved the attack fixture and verified real
median, but did not improve every group.


## Comparison on the common clips

The shared model evaluation uses different metrics from the song-clock
replay above. Its replay.mjs and score.py were run locally with no models.
All 128 files used the same references, 5 ms steps and 6 s polls.
Tables use the 44 alignment-verified Beatles excerpts and all 58 unseen
synthetic clips. The two verified weak examples are Love You To and Within
You Without You. These labels describe the supplied excerpts and are too
few for conclusions on real weak music. No Queen or Carole King PCM matched.
The synthetic weak clips have soft chords, arpeggios and legato voices,
at 64, 92, 120 and 152 BPM with two seeds each. The four rubato excerpts
have irregular labelled notes. Separate pads, drones and free noise have
no beats. No claim about solo vocals or guitar follows from these fixtures.
Model scores on the Beatles may reflect training overlap.

The scorer drops the first five seconds live. F and F15 are mean per-clip
70 ms F in percent, F15 starting at 15 s. Errors in ms are pooled over
emitted pulses, signed bias is median. Off is percent beyond 0.4 cycles.
Tempo scores compare median intervals per clip, counting abstentions.
Wrong is unmatched pulses per minute, PPM all pulses per minute, first
is median seconds among clips with pulses. Empty is percent with none,
quiet is mean percent of time until first pulse including empty clips.
CPU is mean percent of a core from Linux thread CPU time over the excerpt,
22.05 kHz mono, excluding IPC, rendering and key analysis. Grid CPU is
amortized one-pass cost. A dash indicates unavailable. Baseline grid scores
are raw as in the shared comparison before persistence filtering.

| Group | System | Mode | n | F | F15 | med | p90 | bias | off | exact | octave | wrong | PPM | first | empty | quiet | CPU |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| drums | old | whole | 24 | 97.2 | - | 3 | 6 | -2 | 4.0 | 91.7 | 100.0 | 5.0 | 123.3 | 0.3 | 0.0 | 0.6 | - |
| drums | final | whole | 24 | 97.2 | - | 5 | 8 | 5 | 4.0 | 91.7 | 100.0 | 5.0 | 123.3 | 0.3 | 0.0 | 0.6 | 0.245 |
| drums | old | live0 | 24 | 62.7 | 66.9 | 52 | 112 | 52 | 1.1 | 58.3 | 100.0 | 17.6 | 76.9 | 12.4 | 0.0 | 20.7 | - |
| drums | final | live0 | 24 | 74.2 | 79.8 | 9 | 36 | 8 | 0.1 | 58.3 | 100.0 | 6.0 | 76.9 | 12.4 | 0.0 | 20.6 | 0.072 |
| drums | harmonic | live0 | 24 | 84.8 | 90.8 | 5 | 17 | 1 | 0.0 | 91.7 | 100.0 | 5.4 | 95.0 | 12.4 | 0.0 | 20.6 | 1.801 |
| drums | old | live0.5 | 24 | 63.5 | 67.0 | 52 | 111 | 52 | 0.8 | 58.3 | 100.0 | 17.5 | 77.9 | 11.8 | 0.0 | 19.6 | - |
| drums | final | live0.5 | 24 | 74.7 | 79.9 | 8 | 35 | 8 | 0.0 | 58.3 | 100.0 | 5.9 | 77.6 | 11.9 | 0.0 | 19.9 | 0.072 |
| drums | old | live1 | 24 | 64.1 | 67.3 | 52 | 111 | 52 | 0.5 | 58.3 | 100.0 | 17.4 | 78.5 | 11.4 | 0.0 | 19.0 | - |
| drums | final | live1 | 24 | 75.4 | 80.1 | 8 | 35 | 8 | 0.0 | 58.3 | 100.0 | 5.8 | 78.5 | 11.4 | 0.0 | 19.0 | 0.072 |
| drums | old | live2 | 24 | 65.4 | 67.7 | 52 | 111 | 52 | 0.4 | 58.3 | 100.0 | 17.0 | 80.0 | 10.5 | 0.0 | 17.5 | - |
| drums | final | live2 | 24 | 76.6 | 80.3 | 8 | 33 | 8 | 0.0 | 58.3 | 100.0 | 5.5 | 80.0 | 10.5 | 0.0 | 17.4 | 0.072 |
| weak | old | whole | 24 | 70.6 | - | 28 | 325 | 15 | 15.3 | 45.8 | 79.2 | 39.8 | 119.0 | 0.4 | 0.0 | 0.6 | - |
| weak | final | whole | 24 | 67.3 | - | 34 | 320 | 8 | 16.0 | 41.7 | 75.0 | 38.7 | 114.0 | 0.4 | 4.2 | 4.8 | 0.198 |
| weak | old | live0 | 24 | 37.6 | 41.0 | 83 | 280 | 59 | 15.1 | 54.2 | 66.7 | 47.1 | 83.7 | 12.4 | 16.7 | 34.1 | - |
| weak | final | live0 | 24 | 61.3 | 65.8 | 42 | 264 | 31 | 6.6 | 54.2 | 66.7 | 16.6 | 77.5 | 12.3 | 20.8 | 37.5 | 0.059 |
| weak | harmonic | live0 | 24 | 61.7 | 66.4 | 37 | 306 | 20 | 8.3 | 58.3 | 66.7 | 17.9 | 80.3 | 12.3 | 20.8 | 37.4 | 1.449 |
| weak | old | live0.5 | 24 | 40.2 | 43.7 | 78 | 273 | 56 | 12.5 | 54.2 | 66.7 | 45.1 | 84.6 | 11.7 | 16.7 | 33.3 | - |
| weak | final | live0.5 | 24 | 62.1 | 66.3 | 41 | 261 | 30 | 6.6 | 54.2 | 66.7 | 16.4 | 78.4 | 11.7 | 20.8 | 36.7 | 0.059 |
| weak | old | live1 | 24 | 39.7 | 42.9 | 79 | 276 | 54 | 12.1 | 54.2 | 66.7 | 46.2 | 85.5 | 11.1 | 16.7 | 32.7 | - |
| weak | final | live1 | 24 | 62.3 | 66.3 | 41 | 266 | 30 | 6.6 | 54.2 | 66.7 | 16.7 | 79.2 | 11.3 | 20.8 | 36.2 | 0.059 |
| weak | old | live2 | 24 | 38.3 | 41.3 | 82 | 274 | 58 | 11.3 | 54.2 | 66.7 | 49.0 | 87.1 | 10.4 | 16.7 | 31.4 | - |
| weak | final | live2 | 24 | 63.0 | 66.5 | 41 | 264 | 30 | 6.6 | 54.2 | 66.7 | 16.9 | 80.7 | 10.3 | 20.8 | 34.9 | 0.059 |
| rubato | old | whole | 4 | 66.4 | - | 3 | 263 | -1 | 8.2 | 25.0 | 25.0 | 32.8 | 95.0 | 0.3 | 0.0 | 0.6 | - |
| rubato | final | whole | 4 | 0.0 | - | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.252 |
| rubato | old | live0 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | - |
| rubato | final | live0 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.063 |
| rubato | harmonic | live0 | 4 | 3.2 | 3.6 | 170 | 380 | 62 | 21.1 | 0.0 | 0.0 | 8.7 | 10.6 | 36.5 | 75.0 | 90.2 | 1.34 |
| rubato | old | live0.5 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | - |
| rubato | final | live0.5 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.063 |
| rubato | old | live1 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | - |
| rubato | final | live1 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.063 |
| rubato | old | live2 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | - |
| rubato | final | live2 | 4 | 0.0 | 0.0 | - | - | - | - | 0.0 | 0.0 | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.063 |
| nopulse | old | whole | 6 | - | - | - | - | - | - | - | - | 111.8 | 111.8 | 0.3 | 0.0 | 0.4 | - |
| nopulse | final | whole | 6 | - | - | - | - | - | - | - | - | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.243 |
| nopulse | old | live0 | 6 | - | - | - | - | - | - | - | - | 46.0 | 46.0 | 12.0 | 33.3 | 46.7 | - |
| nopulse | final | live0 | 6 | - | - | - | - | - | - | - | - | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.072 |
| nopulse | harmonic | live0 | 6 | - | - | - | - | - | - | - | - | 45.8 | 45.8 | 12.0 | 33.3 | 46.7 | 1.266 |
| nopulse | old | live0.5 | 6 | - | - | - | - | - | - | - | - | 46.5 | 46.5 | 11.5 | 33.3 | 46.1 | - |
| nopulse | final | live0.5 | 6 | - | - | - | - | - | - | - | - | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.072 |
| nopulse | old | live1 | 6 | - | - | - | - | - | - | - | - | 46.7 | 46.7 | 11.0 | 33.3 | 45.6 | - |
| nopulse | final | live1 | 6 | - | - | - | - | - | - | - | - | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.072 |
| nopulse | old | live2 | 6 | - | - | - | - | - | - | - | - | 47.6 | 47.6 | 10.0 | 33.3 | 44.4 | - |
| nopulse | final | live2 | 6 | - | - | - | - | - | - | - | - | 0.0 | 0.0 | - | 100.0 | 100.0 | 0.072 |
| real_verified | old | whole | 44 | 81.9 | - | 20 | 293 | -10 | 15.1 | 77.3 | 93.2 | 27.3 | 131.8 | 0.3 | 0.0 | 0.4 | - |
| real_verified | final | whole | 44 | 82.4 | - | 17 | 295 | -4 | 15.1 | 77.3 | 93.2 | 26.8 | 131.8 | 0.3 | 0.0 | 0.5 | 0.198 |
| real_verified | old | live0 | 44 | 21.3 | 22.4 | 100 | 203 | -19 | 12.0 | 56.8 | 68.2 | 40.2 | 62.3 | 12.5 | 25.0 | 47.7 | - |
| real_verified | final | live0 | 44 | 27.4 | 28.8 | 77 | 216 | -4 | 14.3 | 56.8 | 68.2 | 33.5 | 62.2 | 12.5 | 27.3 | 47.7 | 0.065 |
| real_verified | harmonic | live0 | 44 | 29.2 | 30.7 | 88 | 239 | 5 | 18.8 | 61.4 | 79.5 | 44.1 | 75.6 | 12.3 | 11.4 | 39.5 | 1.711 |
| real_verified | old | live0.5 | 44 | 21.1 | 22.1 | 100 | 203 | -17 | 11.1 | 56.8 | 68.2 | 40.8 | 63.0 | 11.9 | 25.0 | 47.1 | - |
| real_verified | final | live0.5 | 44 | 28.0 | 29.2 | 75 | 217 | -6 | 14.8 | 56.8 | 68.2 | 33.4 | 63.0 | 11.9 | 25.0 | 47.1 | 0.065 |
| real_verified | old | live1 | 44 | 21.1 | 21.6 | 98 | 208 | -20 | 11.9 | 56.8 | 68.2 | 41.7 | 63.9 | 11.3 | 25.0 | 46.4 | - |
| real_verified | final | live1 | 44 | 28.9 | 29.8 | 73 | 216 | -5 | 14.7 | 56.8 | 68.2 | 33.2 | 63.7 | 11.3 | 25.0 | 46.5 | 0.065 |
| real_verified | old | live2 | 44 | 23.5 | 23.8 | 95 | 207 | -23 | 13.3 | 56.8 | 68.2 | 40.6 | 65.3 | 10.4 | 25.0 | 45.1 | - |
| real_verified | final | live2 | 44 | 30.5 | 30.9 | 70 | 218 | -5 | 14.9 | 56.8 | 68.2 | 32.8 | 65.2 | 10.5 | 25.0 | 45.2 | 0.065 |
| real_weak | old | whole | 2 | 99.6 | - | 12 | 33 | -9 | 0.0 | 100.0 | 100.0 | 0.5 | 125.5 | 0.1 | 0.0 | 0.2 | - |
| real_weak | final | whole | 2 | 99.6 | - | 10 | 31 | -2 | 0.0 | 100.0 | 100.0 | 0.5 | 125.5 | 0.1 | 0.0 | 0.2 | 0.195 |
| real_weak | old | live0 | 2 | 28.9 | 27.6 | 106 | 202 | 92 | 12.0 | 100.0 | 100.0 | 71.4 | 104.7 | 12.2 | 0.0 | 20.4 | - |
| real_weak | final | live0 | 2 | 57.6 | 60.2 | 36 | 199 | 20 | 13.1 | 100.0 | 100.0 | 38.2 | 104.1 | 12.2 | 0.0 | 20.3 | 0.063 |
| real_weak | harmonic | live0 | 2 | 53.8 | 55.8 | 50 | 201 | 37 | 13.6 | 100.0 | 100.0 | 42.5 | 104.1 | 12.2 | 0.0 | 20.3 | 1.486 |
| real_weak | old | live0.5 | 2 | 7.1 | 1.6 | 119 | 196 | 112 | 10.9 | 100.0 | 100.0 | 97.1 | 105.2 | 11.7 | 0.0 | 19.6 | - |
| real_weak | final | live0.5 | 2 | 58.8 | 60.7 | 33 | 199 | 20 | 13.5 | 100.0 | 100.0 | 37.6 | 105.2 | 11.7 | 0.0 | 19.5 | 0.063 |
| real_weak | old | live1 | 2 | 10.9 | 4.9 | 117 | 193 | 112 | 9.2 | 100.0 | 100.0 | 93.8 | 106.3 | 11.3 | 0.0 | 18.8 | - |
| real_weak | final | live1 | 2 | 59.5 | 60.7 | 30 | 199 | 18 | 13.3 | 100.0 | 100.0 | 37.6 | 106.3 | 11.2 | 0.0 | 18.7 | 0.063 |
| real_weak | old | live2 | 2 | 16.0 | 8.8 | 116 | 194 | 112 | 10.6 | 100.0 | 100.0 | 89.4 | 108.0 | 10.3 | 0.0 | 17.1 | - |
| real_weak | final | live2 | 2 | 61.4 | 61.4 | 28 | 199 | 18 | 13.6 | 100.0 | 100.0 | 36.5 | 108.0 | 10.3 | 0.0 | 17.1 | 0.063 |

### Threshold sweep

Columns are clear, weak and verified real F, then wrong pulses/min on
the six pulse-free clips. Thresholds were selected on these clips, so
this comparison is exploratory. Independent confirmation is needed.

| gate | floor | clear | weak | verified | false/min |
|---|---:|---:|---:|---:|---:|
| live phase | none | 74.2 | 62.4 | 27.2 | 46.0 |
| live phase | .05 | 74.2 | 61.8 | 27.2 | 4.2 |
| live phase | .08 | 74.2 | 61.2 | 27.2 | 0.0 |
| live phase | .1 | 74.2 | 59.3 | 26.8 | 0.0 |
| live phase | .12 | 74.2 | 58.5 | 26.4 | 0.0 |
| live phase | .15 | 74.2 | 58.5 | 24.0 | 0.0 |
| live phase | .2 | 71.7 | 56.8 | 12.4 | 0.0 |
| grid confidence | 0.55 | 97.2 | 67.3 | 82.4 | 111.8 |
| grid confidence | 0.65 | 97.2 | 66.0 | 82.4 | 77.3 |
| grid confidence | 0.7 | 97.2 | 60.5 | 80.9 | 18.7 |
| grid confidence | 0.75 | 97.2 | 60.5 | 77.2 | 18.7 |
| grid confidence | 0.8 | 97.2 | 58.3 | 64.4 | 0.0 |

## Initial trailing-grid experiment

**Evaluator only (795639f5).** Every setting met the F and CPU targets on
groups with beat labels. For the pulse-free group F is undefined, so the
no-regression rule was applied to the percentage of clips correctly left
silent. This fell from 100% to 33–50% across all nine settings. Production
playback was unchanged at this stage. The gated follow-up below supersedes this decision.

The lowest CPU setting within two verified F points of the best was 12 s
of history and 3 s between polls. Each run starts at 6 s, decimates new
22.05 kHz mono PCM once, caches spectral levels, and recomputes flux
normalization, tempo and DP on the current window. With grid confidence
at least 0.60, use the median pairwise slope and median intercept over
the last seven seconds of cleaned beats. Otherwise try the existing live
estimator on up to 12 s. The normal lock and display clock run at zero
device delay. Only the replay bypasses the eight-second analysis minimum.

Verified columns cover 44 excerpts. Lock and first pulse are median seconds
among successful clips. CPU is aggregate thread time across all 128 clips
as percent of one core, excluding playback, key detection and UI. Drums
and weak are F on the two 24-clip groups. False is wrong pulses/min on six
pulse-free clips. No jumps exceeded 0.12 cycles per 5 ms in any replay.

| Window/poll (s) | F | F15 | med | p90 | bias | off | exact | octave | wrong/min | PPM | first | lock | drums | weak | false | CPU % |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| current | 27.4 | 28.8 | 77 | 216 | -4 | 14.3 | 56.8 | 68.2 | 33.5 | 62.2 | 12.5 | 12 | 74.2 | 61.3 | 0.0 | 0.065 |
| 12/2 | 73.0 | 73.4 | 29 | 246 | -3 | 12.8 | 75.0 | 86.4 | 33.8 | 125.0 | 6.3 | 6.0 | 96.3 | 67.8 | 58.9 | 0.394 |
| 12/3 | 71.9 | 72.6 | 32 | 265 | -2 | 13.3 | 75.0 | 86.4 | 36.0 | 126.1 | 6.3 | 6.0 | 96.3 | 67.3 | 70.2 | 0.307 |
| 12/6 | 63.0 | 62.9 | 44 | 248 | -5 | 14.3 | 75.0 | 88.6 | 46.6 | 125.6 | 6.3 | 6.0 | 96.1 | 68.1 | 58.9 | 0.209 |
| 20/2 | 72.9 | 73.2 | 29 | 273 | -2 | 14.2 | 75.0 | 90.9 | 35.4 | 126.5 | 6.3 | 6.0 | 96.3 | 67.5 | 42.0 | 0.58 |
| 20/3 | 72.4 | 73.2 | 31 | 263 | -2 | 13.9 | 75.0 | 90.9 | 35.9 | 127.1 | 6.3 | 6.0 | 96.3 | 67.7 | 54.4 | 0.425 |
| 20/6 | 65.0 | 65.3 | 42 | 250 | -3 | 13.3 | 75.0 | 90.9 | 44.6 | 126.4 | 6.3 | 6.0 | 96.1 | 66.6 | 39.8 | 0.271 |
| 30/2 | 72.4 | 72.6 | 29 | 272 | -2 | 14.3 | 72.7 | 88.6 | 36.2 | 126.9 | 6.3 | 6.0 | 96.3 | 67.2 | 40.0 | 0.755 |
| 30/3 | 71.9 | 72.6 | 31 | 261 | -2 | 13.3 | 75.0 | 90.9 | 36.3 | 127.0 | 6.3 | 6.0 | 96.3 | 66.9 | 56.2 | 0.537 |
| 30/6 | 64.9 | 65.1 | 42 | 250 | -3 | 12.7 | 75.0 | 90.9 | 45.2 | 127.2 | 6.3 | 6.0 | 96.1 | 66.7 | 37.8 | 0.329 |

At 12/3, verified F gained 44.5 points, but p90 rose 49 ms. A short
window could start a lock that persisted through later abstentions.
Four of six pulse-free clips started a pulse, versus none before. The four
rubato clips also went from zero to 51.8 wrong pulses/min. No trained
models ran. To reproduce, use phase_eval with --features phase-eval and
arguments CACHE/tmp/root trailing on CACHE/tmp/ours.in. Pipe the JSONL
through scripts/phase/trailing.mjs with Node 22, then through
scripts/phase/score_trailing.py CACHE/scripts with the shared scoring
environment to get all columns by group. CACHE here is beat-model-eval.

## Production live grid and confirmation policy

**The original release minimum passed. The fresh pulse-free holdout exceeded
the false-pulse limit.** On 44 verified Beatles excerpts the production
path gained 36.1 F points over the previous live method. Median absolute
error fell 47 ms but the 90th percentile rose 61 ms. The gate trades recall
and speed for fewer false starts. It missed the preferred F targets of
65/92/61 and first pulse by 0.3 s. The original six pulse-free and four
rubato clips all stayed silent. See the independent controls below before
deciding whether to accept the remaining ambient risk.

| Method | Verified F | Median / p90 ms | Drums F | Weak F | Pulse-free wrong/min | Rubato wrong/min | Verified first s | CPU % |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Previous live | 27.4 | 77 / 216 | 74.2 | 61.3 | 0 | 0 | 12.5 | 0.065 |
| 12/3 without gate, starts at 6 s | 71.9 | 32 / 265 | 96.3 | 67.3 | 70.2 | 51.8 | 6.3 | 0.307 |
| 12/3 gated | 63.5 | 30 / 277 | 90.6 | 60.1 | 0 | 0 | 12.3 | 0.646 |

The following rows use the shared scorer at 70 ms with the same five-second
exclusion. F15 starts at 15 seconds. Off, exact, octave and silent are
percentages. Wrong counts unmatched emitted beats per scored minute.
First and lock are medians in seconds among successful clips. No phase
steps exceeded 0.12 cycles per 5 ms during continuous display. After a
release the next visible pulse starts a new sequence. CPU measures thread
time in the optimized dev evaluator per audio second, including conversion
from 22.05 kHz mono and fallback, excluding key, tap copy, IPC and rendering.
The three CPU runs were separate, so their difference cannot isolate gate cost.

| Group | n | F | F15 | med | p90 | bias | off | exact | octave | wrong | PPM | first | lock | silent | CPU % |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Verified | 44 | 63.5 | 68.7 | 30 | 277 | -2 | 14.1 | 79.5 | 93.2 | 25.7 | 95.4 | 12.3 | 12 | 0 | 0.702 |
| All real | 70 | 60.5 | 65.8 | 36 | 249 | -6 | 14.2 | 82.9 | 92.9 | 30.4 | 98.1 | 12.3 | 12 | 0 | 0.693 |
| Real weak | 2 | 70.5 | 76.4 | 30 | 97 | 4 | 4.3 | 100 | 100 | 12.5 | 88.3 | 13.6 | 13.5 | 0 | 0.729 |
| Drums | 24 | 90.6 | 97.1 | 8 | 14 | 7 | 4 | 91.7 | 100 | 4.4 | 107.8 | 12.3 | 12 | 0 | 0.528 |
| Weak | 24 | 60.1 | 65.0 | 31 | 318 | 11 | 13.9 | 50 | 83.3 | 19.9 | 80.8 | 12.4 | 12 | 4.2 | 0.607 |
| Pulse-free | 6 | — | — | — | — | — | — | — | — | 0 | 0 | — | — | 100 | 0.739 |
| Rubato | 4 | 0 | 0 | — | — | — | — | 0 | 0 | 0 | 0 | — | — | 100 | 0.633 |

### Gate selection

Only the decision policy varied on the saved 12/3 observations. The first
eligible window needs eight seconds, so the original cadence supplies
candidates at 9 and 12 seconds. The earlier beat projects to the later
window on the consumed song clock. Starts require two of three observations
within 3% in tempo and 0.12 cycles in phase. Half and double tempo fail.
The selected confidence floor of 0.63 at start, 0.60 thereafter, was the
lowest tested start floor to silence all ten negatives with 0.30-cycle
continuation. This wider tolerance accommodates drift. Two conflicts
release even a confirmed lock. Two misses release a new lock. After three
accepted updates a lock coasts through quiet for up to 15 seconds.
Candidates and the clock reset on playback boundaries.

| Start / continue confidence | Start / continue cycles | Verified F | Drums F | Weak F | Pulse-free wrong/min | Rubato wrong/min |
|---|---|---:|---:|---:|---:|---:|
| .60 / .60 | .12 / .20 | 62.2 | 90.6 | 61.8 | 2.0 | 4.9 |
| .60 / .60 | .12 / .30 | 63.6 | 90.6 | 61.9 | 2.0 | 6.3 |
| .62 / .60 | .12 / .30 | 63.6 | 90.6 | 60.1 | 2.0 | 0 |
| **.63 / .60** | **.12 / .30** | **63.5** | **90.6** | **60.1** | **0** | **0** |
| .65 / .65 | .12 / .30 | 63.2 | 90.6 | 59.7 | 0 | 0 |
| .70 / .60 | .12 / .30 | 62.9 | 90.6 | 59.1 | 0 | 0 |
| .80 / .60 | .12 / .30 | 58.0 | 90.6 | 56.8 | 0 | 0 |

The sweep also included consecutive-only starts and phase thresholds from
0.08 to 0.14. A 0.375 continuation ceiling gained about 0.3 verified
points over 0.30 at the selected start threshold. I kept more margin
against following an offbeat.

### Independent negative controls

Four new seeds per family, 60 seconds each. Both columns use the same
production windows starting at 9 seconds. The ungated run feeds the old
lock directly. No holdout scores were used to set thresholds. Additional
stricter checks on the original cache after seeing this result did not
change the selected policy.

| Family | Ungated wrong/min | Gated wrong/min | Silent gated | CPU % |
|---|---:|---:|---:|---:|
| Soft pads | 103.4 | 43.1 | 1/4 | 0.544 |
| Drones | 30.0 | 1.9 | 3/4 | 0.725 |
| Noise swells | 38.2 | 0 | 4/4 | 0.890 |
| Ambient without arpeggios | 92.7 | 24.0 | 0/4 | 0.714 |
| Speech-like bursts | 67.6 | 1.4 | 3/4 | 0.504 |
| **All pulse-free** | **66.4** | **14.1** | **11/20** | **0.675** |
| Free-tempo piano | 0 | 0 | 4/4 | 0.668 |

Overlapping detuned tones can produce genuine periodic amplitude changes
without an intended musical beat. One pad alone yielded 101 false pulses
with repeated fits near 184 BPM and confidence above 0.90. The gate cannot
reliably reject those fits. These controls are synthetic and the two real
weak excerpts are too few to generalize.

### Implementation and checks

The shared native tap tracks consumed samples and ring resets even without
position metadata. The blocking worker converts only new frames to mono
22.05 kHz, carries fractional coverage across polls, then caches spectral
levels at the existing analysis rate. A seek, generation, track, format,
segment change or missed history rebuilds the bounded cache. The optional
`trailingGrid` flag separates accepted grid candidates from a legacy BPM
fallback. Fallback alone cannot start or renew a pulse. Older servers omit
the flag. The UI shows the locked number and skips persistence during holds.
A live beat view without a grid polls every three seconds, other enabled
BPM/key consumers every six. Teardown cancels the timer and ignores late
results. An already running bounded request may finish. No background loop
or audio callback work was added. Grid priority and delay handling are unchanged.

Replay with `phase_eval CACHE/tmp/root production` on `CACHE/tmp/ours.in`,
then `node scripts/phase/trailing.mjs --gate` and the shared scorer above.
For controls, redirect `scripts/phase/gate_holdout.py SCRATCH` to JSONL and
feed it to `phase_eval SCRATCH production`. Pass the same JSONL path as
the scorer's second argument. Omit `--gate` for the ungated control.

All 2,243 eligible polls matched cached abstentions. Maximum differences
were under 0.000006 BPM and 0.001 ms. The focused Rust run passed 12 tests
with one ignored benchmark. All 53 frontend tests passed. Substituting
the old lock failed all five new gate tests. The rolling cache bounds test
was retained from the earlier experiment. Engine tests were written for
integration to run, so no engine red/green or device result is claimed.
Use focused burrata-engine filters `live_bpm::` and `pcm_tap::`, including
`rolling_stereo_matches_evaluator_across_partial_blocks_and_resets` and
`capture_pcm_returns_only_the_requested_latest_generation_window`.

## Agreement between onset features

The baseline is the production path at 6bd573cc, including the display
lock. The previous 20 pulse-free controls and four free-tempo piano clips
now count as development. See [problem tracks](beat-problem-tracks.md)
for the lowest production scores. All live scores use 70 ms matching,
omit the first five seconds and average over clips, including clips
without a lock. Wrong/min counts unmatched displayed pulses per scored
minute. On pulse-free material every displayed pulse counts as wrong.

### GuitarSet baseline before tuning on guitar

GuitarSet (Xi et al., Zenodo 3371780, CC BY 4.0) supplied all 360 mono
microphone recordings and the JAMS beat_position annotations. I used
the full clips and resampled to 22.05 kHz. Players 00–03 are development,
04–05 are held out. This separates players, though musical material is
shared. The references follow the prescribed beat and can differ from
the player's expressive timing. No timing offsets were fitted.

| Split | Clips | Production F | F after 15 s | Median / p90 ms | Wrong/min | Silent % |
|---|---:|---:|---:|---:|---:|---:|
| Development | 240 | 28.63 | 35.6 | 40 / 275 | 18.3 | 22.1 |
| Held out | 120 | 25.32 | 31.3 | 32 / 253 | 11.7 | 39.2 |
| All | 360 | 27.5 | 34.2 | 38 / 273 | 16.1 | 27.8 |

### Development decisions

A second grid driven directly by frequency-max-filtered magnitude
increases cut the spent controls to 1.4 wrong/min but lost most real
beats (verified F 16.3, weak F 46.0). A second flux curve restricted to
attacks near a spectral change brought verified F back to 63.5 and false
pulses to 0.3/min. Its short 27 ms comparison missed slow legato attacks
and reduced weak F to 58.0. Allowing 82 ms of attack growth and remembering
recent spectral peaks recovered weak F to 60.13, but guitar development
fell from 28.628 to 28.554.
Relaxing the threshold and extending the support window alone restored
guitar F but allowed 5.2 wrong pulses/min. The first frozen candidate used both
fast and slow evidence. It scored 63.3 verified, 90.6 drums and 60.46
weak. Guitar held-out F was unchanged at 25.315. On the first fresh
30 pulse-free clips it cut errors from 21.7 to 12.4/min, missing the
target. Detuned organ still produced 45.6 wrong/min. This failed trial
is reported separately. Those negatives then became development checks.
The second verdict uses new seeds, different chord voicing, partial
weights, noise colour, voice harmonics and piano overtones. No guitar
holdout recordings or errors were used to tune the gate.

### Agreement rule

The first feature remains log-band flux. The second is flux restricted
to the vicinity of spectral attacks. For each FFT bin, measure the
positive rise above 2.25 times the largest of three neighbouring bins in the
reference. The reference is an exponential average of magnitudes
ending nine hops (82 ms) earlier, updated with weight 0.015 per hop.
The delay gives soft notes time to develop. The average addresses the
interference problem because a partial may disappear at a cancellation
and still have a substantial recent average. Comparing with just one
earlier frame mistakes its return for an attack. Mark an attack when
the sum of these rises exceeds 1.5% of total magnitude. A stricter
3× threshold with 2.5% minimum reduced weak F to 59.97.

Keep flux within 132 hops (about 1.2 s) of these events, including soft
notes and subdivisions. All data ends at the poll. Apply the same DP
and robust period/phase fit to both features, reusing the result if
the inputs are identical. Require the BPM ratio within 4% of unity and
circular beat ages within 0.16 cycles. An unsupported grid abstains.
The existing client hold policy still bridges short gaps. Each FFT runs
once. Extra state is nine spectra, a running mean and a bounded Boolean
history. No changes to the whole-track grid or audio callback.

### Reproduction

Use the same production replay and scorer as above. With Python in
isolated mode, run `scripts/phase/guitarset.py READY_DIRECTORY NEW_DIRECTORY`
or `scripts/phase/agreement_holdout.py NEW_DIRECTORY` and save stdout
as JSONL. Feed that JSONL to `phase_eval NEW_DIRECTORY production`, pipe
through `node scripts/phase/trailing.mjs --gate` and pass the JSONL path
as the scorer's second argument. Add `--second` to the control generator
for the final independent set. For GuitarSet, split the JSONL by the
development and heldout prefixes before candidate replay. Both converters
write generated identifiers only. No audio is included in the repository.

### Final verdict for 06cce2bd

**Pass.** The final independent set had 40 pulse-free clips and eight
free-tempo piano clips. All 24 sustained tones remained silent, as did
all eight wind clips. Two synthetic voices still triggered pulses.
The guitar holdout and weak synthetic F scores matched production before
rounding (25.3151885 and 60.0834061 respectively). Guitar accuracy
remains low. The release goal here was to avoid reducing it. The stop
rule therefore applied before the chord-phase or main-flux experiments.

| Group | n | F before → after | Wrong/min before → after | Candidate CPU % |
|---|---:|---:|---:|---:|
| Verified Beatles | 44 | 63.5 → 63.5 | 25.7 → 25.7 | 0.420 |
| Clear drums | 24 | 90.6 → 90.6 | 4.4 → 4.4 | 0.446 |
| Weak synthetic | 24 | 60.08 → 60.08 | 19.9 → 19.9 | 0.453 |
| Guitar development | 240 | 28.63 → 28.63 | 18.3 → 18.3 | 0.410 |
| Guitar held out | 120 | 25.32 → 25.32 | 11.7 → 11.7 | 0.436 |
| Original pulse-free | 6 | — | 0 → 0 | 0.490 |
| Original rubato | 4 | 0 → 0 | 0 → 0 | 0.518 |
| Spent pulse-free | 20 | — | 14.1 → 0.3 | 0.505 |
| First fresh pulse-free, now spent | 30 | — | 21.7 → 1.8 | 0.553 |
| **Final pulse-free** | **40** | — | **12.1 → 0.6** | **0.539** |
| Bowed | 8 | — | 8.6 → 0 | 0.562 |
| Choir | 8 | — | 20.7 → 0 | 0.581 |
| Organ | 8 | — | 28.0 → 0 | 0.551 |
| Wind | 8 | — | 0 → 0 | 0.539 |
| Voice | 8 | — | 3.0 → 3.0 | 0.462 |
| Free-tempo piano | 8 | 0 → 0 | 0 → 0 | 0.511 |

The final pulse-free set went from 50% to 95% silent. CPU went from
0.525% to 0.539% of one core on that set, measured as estimator thread
time in the dev replay with optimization level 2. This excludes key
analysis, IPC, rendering and tap copies. Fourteen focused tempo tests
passed and one benchmark was ignored. The sustained-tone regression
checks both paths on the same signal. The original fit exceeds 0.63
confidence and the new estimator abstains. Separate assertions cover
octave disagreement, phase wrap, offbeats, bounded state and batch parity.
No engine, model or device runs were performed.

## GlobalTap and weak attacks, December 22

**Keep the native low-contrast mix for soft attacks.** Development
F rose on both windows and the full weak set gained 16.11 points.
The held-out paper result was **63.52 → 63.18** (paired 95% interval
for the change −4.88 to +4.27). Full-excerpt F fell 0.67 points
(−4.27 to +3.03). Held-out wrong pulses fell 15.19 → 14.47/min in
the paper window and 16.08 → 14.97/min in the full window. Development
paper errors actually rose 12.04 → 14.04/min. There is no demonstrated
general pop gain or proof of non-inferiority. The decision was frozen
on development. No gate or grid change ships.

**Owner decision for whole songs.** If accepting a runtime, the strongest
next candidate is direct small0 peaks. Float gained 7.67 points over the
grid on held-out paper F (95% interval +2.02 to +13.76) and 8.10 on
full F (+2.73 to +13.54). Int8 lost 0.14 paper points versus float
(−0.30 to +0.002) and cut the graph size nearly in half. Prefer float
for a tract prototype given the numerical and speed checks below.
Int8 ORT merits consideration if memory is the constraint. Adding DP
reduced held-out paper errors from 13.62 to 8.85/min but produced
89.9 wrong pulses/min on pulse-free controls and hurt weak attacks.
Even direct peaks exceed 5/min there. Check abstention before adoption.

**Keep models out of live playback for this release.** Trailing small0
gained 4.58 paper points versus the mix (−2.18 to +11.37) and 6.25
full points (+0.70 to +11.88). It lost 23.26 points on matched weak
clips and spent about a quarter core. The hybrid still ran inference
on 88% of held-out polls. Beat This! Live gained 13.06 paper points
over trailing small0 (+8.03 to +18.34) at model timestamps. Without
compensation even one-frame delivery projects to 67.43 F. The
four-frame version has little quantization loss at its timestamps,
but waiting for the block moves many pulses outside tolerance.
Both Live variants also produced about 24 false pulses/min on controls.

### Matched comparison

F at 70 ms in percent, except the last column. GlobalTap uses the
paper window (96 development, 99 held out). The two ×4 rows use 20
clips per split. On those same 20, float Live scored 84.88 and 88.24.
Other columns use the same 11 verified Beatles, 12 drums, 12 weak,
12 GuitarSet and 10 pulse-free files across methods. Delivered rows
estimate timing without buffering. Causal means Beat This! Live.

| Method | Dev | Held out | Beatles | Drums | Weak | Guitar | Free errors/min |
|---|---:|---:|---:|---:|---:|---:|---:|
| Live baseline | 64.20 | 63.52 | 70.97 | 90.62 | 58.72 | 17.38 | 1.09 |
| Live mix | 65.12 | 63.18 | 70.04 | 90.62 | 77.31 | 17.38 | 1.09 |
| Live small0 | 74.63 | 67.75 | 79.73 | 88.28 | 54.05 | 23.54 | 0.00 |
| Live hybrid | 73.52 | 67.11 | 79.73 | 90.62 | 65.94 | 17.38 | 1.09 |
| Live causal | 84.34 | 80.81 | 98.27 | 99.74 | 80.31 | 68.27 | 24.33 |
| Live causal delivered | 74.94 | 67.43 | 94.80 | 99.51 | 60.61 | 57.36 | 24.33 |
| Live int8 ×4 | 84.80 | 88.41 | 98.46 | 99.96 | 79.68 | 68.40 | 24.22 |
| Live int8 ×4 delivered | 22.58 | 27.38 | 50.34 | 34.90 | 15.97 | 20.85 | 24.11 |
| Whole grid | 72.42 | 77.20 | 88.17 | 97.15 | 65.67 | 37.30 | 63.40 |
| Whole small0 | 87.10 | 84.87 | 98.49 | 96.81 | 70.88 | 75.16 | 7.70 |
| Whole int8 | 87.19 | 84.73 | 98.52 | 96.84 | 70.80 | 75.12 | 8.80 |
| Whole small0 + DP | 86.29 | 84.75 | 96.59 | 97.14 | 57.77 | 71.28 | 89.90 |

### Entire annotated excerpt, seconds 0–30

| Method | Dev F | Held F | Held octave F | Held midpoint F | Held wrong/min | First s |
|---|---:|---:|---:|---:|---:|---:|
| Live baseline | 65.40 | 63.70 | 69.58 | 10.44 | 16.08 | 15.28 |
| Live mix | 65.86 | 63.02 | 69.21 | 9.35 | 14.97 | 15.28 |
| Live small0 | 73.80 | 69.27 | 76.54 | 4.72 | 10.59 | 15.42 |
| Live hybrid | 72.19 | 68.72 | 76.04 | 5.14 | 10.69 | 15.30 |
| Live causal | 84.03 | 80.00 | 89.68 | 8.75 | 15.74 | 1.04 |
| Live causal delivered | 75.01 | 67.70 | 76.08 | 8.10 | 28.69 | 1.07 |
| Live int8 ×4 | 83.09 | 88.91 | 96.15 | 5.61 | 15.10 | 0.81 |
| Live int8 ×4 delivered | 24.66 | 32.07 | 36.78 | 6.17 | 76.90 | 0.85 |
| Whole grid | 71.33 | 76.04 | 83.97 | 11.81 | 21.27 | 0.25 |
| Whole small0 | 86.00 | 84.14 | 93.82 | 8.18 | 14.24 | 0.28 |
| Whole int8 | 86.05 | 84.06 | 93.72 | 8.10 | 14.16 | 0.28 |
| Whole small0 + DP | 85.38 | 84.17 | 93.47 | 4.99 | 9.27 | 0.18 |

### Design and coverage

GlobalTap development supplied 99 files and 96 passed alignment. The
held-out split supplied 100 files and 99 passed. The rule was zero-offset
agreement ≥0.60. No per-song shifts were fitted. The alignment check
itself compares small0 peaks to published model output, so filtering
could favour the model. The supplied published scores (madmom 89.7,
Beat This! 84.1) are context only. This replay uses filtered songs,
small0 and all available file context. It cannot establish a ranking
against either published system.

I opened GlobalTap held-out data once after freezing the native change
and evaluator. Each accepted file was decoded once for all methods.
Audio starts at file time zero and the annotations start at 30 s.
Paper and full windows are 40–55 and 30–60 s on the file. Each clip
contributes equally. Matching is one-to-one within ±70 ms.
The [aggregate CSV](beat-globaltap.csv) gives exact F in percent,
the best F against exact, half (either parity) or doubled references,
midpoint-only F separately, unmatched pulses/min at the exact rate,
median first pulse in file seconds among emitting clips, ms/run, CPU
percent, and silent file count. First means first grid beat for whole
methods. Silence scores zero against annotated beats. Pulse-free F is
undefined and the aggregate CSV leaves it blank. A −1 first pulse means
every file stayed silent. In the CSV, `base` is 13cc996e and `bc` is
2498b81a. `smallN` discards N frames. `live` denotes Beat This! Live,
`live-paired` restricts it to the streaming comparison and `q4` is
four-frame Live int8. Whole `fp`, `q` and `fit` refer to small0 float,
int8 and fitted float respectively. Paired intervals use 10,000 bootstrap resamples
of songs and describe sampling uncertainty, excluding alignment and
annotation uncertainty.

GlobalTap is the independent model comparison. Beatles and GuitarSet
overlap training data. The paired auxiliary sample uses every fourth
verified Beatles clip, every other synthetic drum and weak clip, offsets
10 and 35 of each player's 60 guitars and seeds 0 and 4 of each of five
pulse-free timbres. Those positions were fixed independently of scores
to fit the CPU budget. Auxiliary scores cover 5 s to end live and the
entire file for whole methods, clipping annotations to actual audio length.
The 4-frame streaming subset uses every fifth GlobalTap split index
before alignment filtering and the same paired auxiliary sample.

### What changed

The production change reuses the packed real FFT. The live history
stores six bands of both adjacent-bin phase slope and log flux relative
to the ±1-bin maximum two hops earlier. Only windows with onset
mean-square divided by squared mean below 4 switch from ordinary flux
to 40% falling group delay and 60% vibrato-suppressed flux, normalized
by band. History bounds, independent attack support, the gate, UI,
timing compensation, API and whole grid are unchanged.

On all auxiliary native files, verified Beatles F was 63.30 → 63.31
(44), clear drums 90.64 → 90.64 (24), weak attacks 60.04 → 76.15 (24),
GuitarSet 27.51 → 27.50 (360), pulse-free errors 2.65 → 2.54/min (40,
35 silent both ways). Weak wrong pulses fell from 19.91 to 10.00/min.
Guitar players 00–03 moved 28.62 → 28.60, players 04–05 stayed at
25.30 (120 takes). The mix helps synthesized soft attacks. Evidence of
general improvement on real drumless performances is missing.

The trailing small0 experiment used 9 s on its first model call, then
the last 12 s every 3 s. It fitted a median pairwise period and median
intercept to the final 7 s of peaks. Confidence multiplies interval
regularity by mean peak probability. The display ran the application's
start/hold gate and phase clock. Dropping 0, 3, 6, 12 and 25 frames gave
development paper F 74.63, 74.44, 73.74, 73.09 and 73.60 respectively.
I froze **zero**. Full F at 25 and 0 differed by under 0.01 point.
The hybrid substitutes the model on low-contrast polls, using a fresh
window to classify contrast. This approximates cached FFT framing.
Its cost includes native tracking plus selected inference and excludes
the duplicate offline contrast calculation. Development used the model
on 85% of polls. The fit variant sends interpolated small0 probabilities
through our whole-track DP with activation timestamps and a 0.60 gate.

The main table scores ideal song-clock timestamps. The offline simulation
assumes estimates are ready at poll boundaries. No look-ahead, device
delay or renderer compensation was changed. For Live, a second sensitivity
calculation adds the 512-sample centred FFT delay and 6.89 ms of inference.
For 4-frame int8 it additionally waits for the end of the block and uses
its measured step cost instead. The estimate omits scheduler and device
jitter. Even with perfectly recorded output timestamps, batching can miss
the display deadline. Eight frames can wait 140 ms before computation.

### Continuous radio and weak evidence

I joined the 96 aligned development excerpts in split order with linear
3–6 s crossfades and no resets. Ground truth changes at equal gain.
Old persistence is the mean time of the last pulse exclusive to the
extrapolated old beat before relock, counting none as zero. Coincidental
matches can extend it. Relock is the median time to the first of four
consecutive matches within 3.6 new periods, among transitions satisfying
that rule within 20 s. All four missed 47 of 95 transitions. F and wrong
pulses/min cover −3 to +9 s around the midpoint.

| Native live | Old s | Relock s | F | Wrong/min |
|---|---:|---:|---:|---:|
| Baseline | 5.59 | 13.72 | 30.59 | 45.00 |
| Baseline + memory | 5.77 | 13.72 | 31.61 | 45.95 |
| Mix | 4.99 | 13.64 | 28.94 | 45.26 |
| Mix + memory | 5.20 | 13.64 | 29.28 | 45.42 |

Memory decayed by 0.88 per poll, blended 20% of nearby tempo history
and abstained on strong octave conflicts. Phase came from the new window.
It added under 0.004% of a core, failed to speed relock and slightly
increased errors. I dropped it. The mix also loses 1.65 F points versus
baseline around transitions. Radio changes remain a weak spot.

Only 12 of 17 unannotated examples were available. After 12 s, mix vs
Live pairwise F was 100 on drums (1), 81.2 on guitar (3), 41.2 on piano
(2), 57.3 on strings (1), 27.7 on octave ambiguity (2), 48.2 on tempo
changes (2) and 8.4 on voice (1). This is weak evidence of agreement.
Neither method supplies ground truth for the other.

### Cost and deployment

One CPU thread per inference process. The replay used up to two such
workers at low priority. All times are CPU time. Load varied substantially
so small differences in timing are inconclusive. The detailed CSV gives
per-group CPU divided by **all** audio seconds, including startup.
The table below divides steady-state cost by the real interval.
A whole-file run is amortized over 62 seconds. Native figures use the
development replay, Rust dev opt-level 2. They exclude decoding, key analysis,
IPC and rendering. The 6 s fallback poll counts toward native cost.
Peak RSS is the Linux process high-water mark in MiB. Native RSS includes
a full replay buffer. Model probes include the Python host, graph and
runtime. RSS is neither model size nor an app allocation forecast.

| Candidate | ms/run | % core | RSS MiB | Model MiB |
|---|---:|---:|---:|---:|
| Live baseline / mix, 3 s | 19.5 / 27.7 | 0.65 / 0.92 | 10.9 / 10.8 | 0 |
| Native whole grid | 209 | 0.34 | 11.6 | 0 |
| Whole small0 float / int8, ORT | 9882 / 9674 | 15.9 / 15.6 | 1410 / 518 | 10.01 / 5.21 |
| Whole small0 float + fit | 9962 | 16.1 | ~1410 plus separate fitter | 10.01 |
| Trailing small0 / hybrid, 3 s | 937 / 789 | 31.2 / 26.3 | ~298 plus native history | 10.01 |
| Live, 1 frame, ORT float / int8 | 6.89 / 5.55 | 34.4 / 27.7 | 97 / 89 | 8.90 / 3.62 |
| Live, 4 frames, ORT float / int8 | 14.13 / 14.40 | 17.7 / 18.0 | 98 / 90 | 8.90 / 3.62 |
| Live, 8 frames, ORT float / int8 | 16.66 / 18.54 | 10.4 / 11.6 | 102 / 94 | 8.90 / 3.62 |
| Live, 1 frame, tract float / int8 | 50.04 / 35.90 | 250.2 / 179.5 | 119 / 116 | 8.90 / 3.62 |
| Live, 4 frames, tract float / int8 | 64.03 / 39.93 | 80.0 / 49.9 | 121 / 115 | 8.90 / 3.62 |
| Live, 8 frames, tract float / int8 | 65.20 / 45.99 | 40.8 / 28.7 | 121 / 116 | 8.90 / 3.62 |

ORT means ONNX Runtime CPU. The whole and trailing RSS estimates use
isolated 1500 and 601 frame probes. The multi-model scoring worker peaked
around 2.5 GiB. The 601-frame float/int8 inference probes took 663/523 ms
with ORT and 1262/2280 ms with tract. The 1500-frame float/int8 probes took 2846/3154 ms
with ORT and 5498/6338 ms with tract. Replay load medians were 16.35
on development and 10.32 on held-out files, with a combined range
of 5.01–48.77. Probe load averages ranged from about 8 to 17 on an eight-logical-CPU host. Live streaming probes include cache
writes over 1200 frames, exclude mel and peak picking and skip two warmup
calls. Their state takes about 15.8 MB. The CSV's causal float row times
a masked full-pass replay for scoring. Use the streaming probes for
deployment estimates.

All three float graphs (small0, one-frame Live and batched Live) ran in
tract on Linux x86-64. Float logit differences stayed under 0.00002.
Quantization uses dynamic int8 MatMul/Gemm weights, leaving other operations
in float. It saved bytes but gave inconsistent speedups. Removing symbolic
intermediate shapes allowed tract to infer the int8 small0 graph at 1500
frames. Its maximum logit difference versus int8 ORT was 0.22 there.
The Live int8 probes differed by up to 0.89 from float reference logits.
Their dynamic scale can depend on an entire batch. Only the float
attention masks have been checked for frame-level causal equivalence.

Native code adds no model or runtime. For scale, the installed Linux ORT
shared library alone is 33.21 MiB, giving about 43.22 MiB with float
small0 or 38.42 MiB with int8. The local tract Python extension is
36.90 MiB, an imperfect proxy for a statically linked Rust build. Tract
offers a Rust inference path. The experiments used external mel extraction,
host state and peak picking. A complete end-to-end Rust port and packaged
sizes for Linux, Windows, macOS and Android arm64 remain unverified.
No inference dependency or weights were added to the product.

### Reproduction and checks

Use the supplied offline evaluation environment. The following commands
assume the repository root, a **new** scratch directory D, the read-only
GlobalTap and beat-model-eval roots G and M, and their existing models,
loaders, reference arrays and venv. Do not reuse a held-out manifest to
tune parameters. All Rust commands use the worktree tempo target,
`CARGO_PROFILE_DEV_OPT_LEVEL=2`, offline mode and at most two jobs.
Build the `phase_eval` example at 13cc996e as `$D/base`, then at
6fcfddd3 as both `$D/fit` and `$D/bc`. Use the following command for
each revision with the same target, checking for recompilation.

```sh
export CARGO_TARGET_DIR="$PWD/.cache/target-tempo" TMPDIR="$PWD/.cache/tmp"
export CARGO_PROFILE_DEV_OPT_LEVEL=2 CARGO_BUILD_JOBS=2 CARGO_NET_OFFLINE=true
export OMP_NUM_THREADS=1 MKL_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1
mkdir -p "$TMPDIR" "$D"
scripts/dev/heavy cargo build --offline --locked -p burrata-tempo --features phase-eval --example phase_eval
```

For auxiliary data use the earlier converters in isolated mode. Put
GuitarSet items in `$D/../round/g.in` and generated PCM under
`$D/../round/audio`. Use `agreement_holdout.py --second` with base
seed 987003 substituted for 456187 in a scratch copy, passing the
output directory before the flag. Its JSON lines and PCM go to
`$D/../round/new.in` and `$D/../round/new`. The model evaluation root
supplies the other verified and synthetic items. No checkpoints are
loaded with unrestricted pickle. All new ONNX files stay in scratch.

```sh
P="$M/venv/bin/python3"
phase_replay() {
    scripts/dev/heavy "$P" -I -B scripts/phase/globaltap.py "$G" "$M" "$D" "$@"
}
phase_replay development prepare
phase_replay development native
phase_replay development quant
phase_replay development order
phase_replay development small
phase_replay development causal
phase_replay development freeze
phase_replay development hybrid
for n in 1 4 8; do
    for mode in export ort ort-q tract tract-q; do
        scripts/dev/heavy "$P" -I -B scripts/phase/live_batch.py "$M" "$D" "$n" "$mode"
    done
done
for graph in "$M/models/beat_this-small0.onnx" "$D/small-int8.onnx"; do
    for frames in 601 1500; do
        for runtime in ort tract; do
            scripts/dev/heavy "$P" -I -B scripts/phase/runtime_probe.py "$graph" "$runtime" "$frames" "$D"
        done
    done
done
for mode in batch table report radio verify; do phase_replay development "$mode"; done
for mode in prepare native suite hybrid table; do phase_replay aux "$mode"; done
for mode in prepare native causal agreement; do phase_replay list "$mode"; done
for mode in prepare suite report; do phase_replay heldout "$mode"; done
```

The suite can also be partitioned by even and odd manifest position
(final argument 0 or 1) within one heavy job. Run `table` once after
both workers finish. The main inputs are decoded at 22.05 kHz mono.
The replay uses `scripts/phase/trailing.mjs --gate` and 5 ms display
sampling. The cleaned-up binary reproduced every experimental development
poll across all 96 clips. The new synthesized vibrato test failed at
92 BPM when refinement was disabled and passed with it enabled.
The focused tempo, phase and trailing library run passed 15 tests with
one ignored benchmark. Engine binaries and devices were outside this run.

## One beat level per song, December 25

Whole-song grids could change between a tempo and its double inside one
song. The interface took the median gap as the tempo, so a grid that spent
half its beats at 180 and half at 90 was shown at about 158. Other slow
songs ran at double tempo throughout: every second pulse fell between the
beats people tap.

`crates/burrata-beats/src/level.rs` now rewrites the decoded beats on one
level. It finds the fast lattice both levels share. From 185 a minute, or
less when much of the song already runs at half of it, the slow level
wins. Which half of the beats stays is decided from the beat likelihood,
the attack strength and the stretches where the model itself ran slowly.
Otherwise the missing beats are filled in. Even grids below 185 and songs
without a common lattice are not touched. The added cost is under 10 ms a
song.

If nothing tells the halves apart, the light method's grid is used when
it has one, else all beats evenly spaced.

GlobalTap clips, small0 with 1000 frames, whole-clip grid scored on the
annotated half minute, F at 70 ms. The first 140 songs were used to choose
the limits, across the usual development/held-out split, so that split is
not a clean test here. The other 55 were scored after the limits were fixed.
"Offbeat" is a grid that fits the midpoints better than the beats.

| Songs | Grid | F | Offbeat | Same tempo | Double | Half | Other |
|---|---|---:|---:|---:|---:|---:|---:|
| 140 for tuning | before | 83.71 | 5 | 104 | 7 | 24 | 5 |
| 140 for tuning | after | 85.49 | 6 | 112 | 3 | 21 | 4 |
| 55 for the test | before | 86.17 | 1 | 41 | 5 | 7 | 2 |
| 55 for the test | after | 87.84 | 2 | 45 | 2 | 7 | 1 |
| 15 of those from Latin countries | before | 80.20 | 0 | 8 | 3 | 3 | 1 |
| 15 of those from Latin countries | after | 82.83 | 1 | 12 | 0 | 3 | 0 |

"After" includes the light method for the songs that stay undecided: 4 of
195. It was right for two, at half tempo for a real 210 and between the
beats for one. Keeping every beat of those four instead gives 88.45 on the
test songs and 85.08 on the Latin ones, at double tempo for two of them.

Real fast music is thin in this set: 13 tuning songs and one test song are
tapped at 165 or more. Of the 13, one mixed grid at 167 went to half
tempo. 66 Beatles excerpts, six of them annotated at 160 to 185,
came out unchanged. Drum and bass and fast swing were not measured.

The live lock (`LiveGridLock`) keeps a beat that two windows confirmed
while later ones disagree, for the same 15 seconds as before. On 99
GlobalTap clips F went from 63.68 to 67.70 and the clips that lose the
pulse after it appeared from 59 to 36. Wrong pulses rose from 16.1 to 22.1
a minute. Beatless controls stayed at 0.46 a minute.

## Radio without a delay, December 26

Radio that plays without a delay, and streams that get no whole-song beats,
use small0 on the last 12 seconds every 5 seconds. The pulse is fitted to the
last 7 seconds and carried forward to now. A stream or song that has just
started is analysed after 6, 9 and 12 seconds. With a radio delay set, the
delayed method stays.

- The light method runs all the time. It drives the pulse until small0 has a
  beat, and again when small0 has had none for 15 seconds. It also notices a
  new song: small0 then starts over with 6 seconds, and the old pulse goes on
  until the new one is found.
- A window at double or half the tempo continues the pulse that runs. A tapped
  correction survives a change of method and a factor of two, and ends at any
  other tempo.
- Nothing is analysed unless a beat view of this stream is visible, it plays,
  and the setting is Balanced or Accurate. One analysis runs at a time, for at
  most a third of the time, for every window length and across song changes.
  If one takes over 5 seconds its answer is dropped and the next try is 120
  seconds later. There is no rule for heat. Below the
  memory limit for the model there is only the light method.

### Gate

Three values of a window count: the contrast of its beats (peak minus the
mean of 6 frames either side), the share of beats on the fitted pulse, and
the share of the pulse that has a beat.

| | Contrast | On the pulse | Covered |
|---|---:|---:|---:|
| One window starts the pulse | 7 | 0.90 | 0.85 |
| Two in a row start it if they agree (tempo 4%, place 15% of a beat) | 4 | 0.80 | 0.70 |
| Follows a running pulse | 3 | 0.60 | 0.50 |

The first gate started on any single window of the second row. It was chosen
on 40 songs and 36 beatless clips and **failed** its check: 1.36 pulses a
minute on 40 other beatless clips, from two clips of plucked notes at random
times. The gate above was made after seeing those clips. It was then fixed and
checked once on 46 newly generated beatless clips and 28 GlobalTap songs not
used before. The limit was 0.5 pulses a minute on beatless music.

| Last check | F at 70 ms | Wrong pulses/min | Songs at 0.8 or more | Beatless pulses/min |
|---|---:|---:|---:|---:|
| small0, 12 s windows | 72.7 | 7.6 | 14 of 28 | 0.00 |
| small0, from a cold start | 63.8 | 10.1 | 11 of 28 | 0.00 |
| Light method | 65.2 | 20.4 | 11 of 28 | 0.82 |
| Both together, as in the app | 76.0 | 11.6 | | 0.82 |

After a cold start small0 has its first pulse at 6 seconds for 8 songs, 9 for
12, 15 for 6, 20 for one, and never for one. In the app the light method can
pulse before that. All beatless pulses of "both together" are the light
method's: speech, voice and random plucked notes.

The beatless clips are synthetic. The small0 windows were computed with the
Python version of the model; the Rust gate gives the same result on all 2,296
windows. The light method ran in a program built on December 22. Real stations,
phones and the cost of one analysis in Rust were not measured. The delayed
method's 937 ms per 12 s window is the best estimate until then.
