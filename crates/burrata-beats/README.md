# Beat This! small0

The embedded float ONNX export of [Beat This!](https://github.com/CPJKU/beat_this)
small0 is from the Institute of Computational Perception, JKU Linz (MIT,
see LICENSE-small0). Source checkpoint name `beat_this-small0.ckpt`. The
local evaluation export `beat_this-small0.onnx` is stored unchanged as
`small0.onnx`, SHA-256
`f94261e6c6329a327f7fa7f8860d3be9d352e6603771cb3e183cf8e8dfe30653`.

The API accepts mono float PCM at 22,050 Hz and returns beat times in ms.
An empty grid means silence. Missing results can be retried. Call on a
background thread. Whole tracks use 600-frame windows with six frames
discarded at each edge. Radio uses 601 frames including both endpoints
of a 12-second window. The network uses only the beat head for timing.

Reference tests use a deterministic click pattern. The expected features
come from torchaudio MelSpectrogram with the parameters in log_mel. Expected
beats come from ONNX Runtime on that spectrogram, before chunk padding.
