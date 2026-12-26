# Beat This! small0

The embedded float ONNX export of [Beat This!](https://github.com/CPJKU/beat_this)
small0 is from the Institute of Computational Perception, JKU Linz (MIT,
see LICENSE-small0). Source checkpoint name `beat_this-small0.ckpt`. The
local evaluation export `beat_this-small0.onnx` is stored unchanged as
`small0.onnx`, SHA-256
`f94261e6c6329a327f7fa7f8860d3be9d352e6603771cb3e183cf8e8dfe30653`.

The API accepts mono float PCM at 22,050 Hz and returns beat times in ms.
An empty grid means silence. Missing results can be retried. Call on a
background thread. Whole tracks prefer 1500-frame windows with six frames
discarded at each edge. Radio uses 601 frames including both endpoints
of a 12-second window. The network uses only the beat head for timing.

Reference tests use a deterministic click pattern. The expected features
come from torchaudio MelSpectrogram with the parameters in log_mel. Expected
beats come from ONNX Runtime on that spectrogram, before chunk padding.

Whole-song grids use method `beat-this-small0`. Version 4 is the 1500-frame
reference, version 3 uses 1000 frames, and legacy version 2 uses 600.
The engine requires 1536 MiB available for 1500, 896 MiB for 1000 and
512 MiB for 600. Android caps the context at 1000. Unknown availability
uses 600. Below 512 MiB inference is deferred. Replaying a track with more
headroom can upgrade its cached grid. The 600-frame emergency fallback
loses context and yielded 23 raw false beats/minute on four controls
versus 4.5 at 1500. Only the reference has full whole-song gate validation.

The worker keeps one plan per analysis. Tract orders operators for memory
use and frees spent intermediates. Mel extraction retains only the current
chunk. The engine asks glibc to trim free pages after the plan drops.

`song` returns one steady tempo level (`level.rs`). `Beats::Unsure` means the
grid may be at double tempo and nothing tells which half to keep.
