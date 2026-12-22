# Beat timing replay

Use scripts/dev/heavy for each command with the shared target and offline Cargo.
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
