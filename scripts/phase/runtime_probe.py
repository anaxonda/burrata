"""One isolated process per model/runtime. CPU, RSS and operator coverage."""
import json
import os
import resource
import sys
import time
from pathlib import Path

import numpy as np

path = Path(sys.argv[1])
backend = sys.argv[2]
n = int(sys.argv[3])
spec = np.random.default_rng(9).random((1, n, 128)).astype('f')
if backend == 'ort':
    import onnxruntime as ort
    options = ort.SessionOptions()
    options.intra_op_num_threads = options.inter_op_num_threads = 1
    model = ort.InferenceSession(str(path), options, providers=['CPUExecutionProvider'])
    def run():
        return model.run(None, {'spect': spec})[0]
else:
    import tract
    if "int8" in path.stem:
        # Quantization adds symbolic intermediate facts that conflict with
        # a concrete replay length. Infer those facts from the input again.
        import onnx
        src = onnx.load(path)
        del src.graph.value_info[:]
        dest = Path(sys.argv[4]) / "inferred.onnx"
        onnx.save(src, dest)
    graph = tract.onnx().load(str(dest if "int8" in path.stem else path))
    graph.set_input_fact(0, f'1,{n},128,f32')
    model = graph.into_model().into_runnable()
    def run():
        return model.run([spec])[0].to_numpy()

dest = Path(sys.argv[4]) / (path.stem + str(n) + '.npy')
first = run()
if backend == 'ort':
    np.save(dest, first)
error = float(np.max(abs(first - np.load(dest))))
start = time.process_time()
for _ in range(3):
    run()
print(json.dumps(dict(model=path.stem, backend=backend, frames=n,
                      cpu_ms=(time.process_time()-start)*1000/3,
                      load=os.getloadavg()[0], error=error,
                      rss_mib=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss/1024,
                      mib=path.stat().st_size/2**20)))
