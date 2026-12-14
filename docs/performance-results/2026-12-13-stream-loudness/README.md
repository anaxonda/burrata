# Stream loudness measurement cost (2026-12-13)

Release build of `burrata-engine` (`cargo build --release -p burrata-engine --examples`), desktop Linux, 8 cores, machine shared with other builds (load average about 20 during the runs, so figures are pessimistic).

## R128 meter microbenchmark (`examples/r128_bench.rs`)

4 minutes of dense 44.1 kHz stereo (about 84 MB of f32), 7 passes, median.

| Chunking | Time per pass | Real-time factor | One core at 1x playback |
|---|---|---|---|
| 256-frame callback batches | 1278 ms (min 1181, max 1414) | 188x | 0.53 % |
| 4410-frame chunks | 1214 ms (min 1154, max 1390) | 198x | 0.51 % |

Allocations during a whole 4-minute pass: 23 (38.8 KB, all `Vec` growth of the per-block list, 2396 blocks); 6 at construction. No allocation per sample or per batch.

## Real-time run through the real PcmTap (`examples/stream_loudness_realtime.rs`)

A paced writer pushes 44.1 kHz stereo exactly as the output callback does (per-sample `push_with_position`, 441 frames every 10 ms, wall-clock paced) for 240 s. The three runs ran at the same time. This measures the engine pieces only; decode, network and the audio device are not part of it.

| Mode | CPU over 240 s | Share of one core | Peak RSS |
|---|---|---|---|
| off (no subscriber) | 2.72 s | 1.13 % | 15 MB |
| drain (subscriber receives every batch, discards) | 2.95 s | 1.23 % | 15 MB |
| on (measurement) | 4.75 s | 1.98 % | 15 MB |

Measurement overhead: 1.80 s per 240 s over the drain baseline = 0.75 % of one core (0.85 % over no subscriber); memory difference is below the 1 MB resolution of the report. Playback already runs a tap subscriber for stream analysis, so the fan-out cost in the drain row is not additional in practice. A repeat play of an already measured source subscribes nothing.
