"""Offline experiment only. Export the live model with a bounded KV ring.

Run with the evaluation environment's model loaders. Inputs are consecutive
frames from one stream. No layer may attend beyond the current query.
"""
import json
import os
import resource
import sys
import time
from pathlib import Path

import numpy as np

names = (['frame', 'pos'] + [f'conv{i}' for i in range(4)]
         + [f'{kv}{i}' for kv in 'kv' for i in range(9)])


def export(n, path):
    import torch
    from torch.nn.functional import conv2d
    from stream import Step, initial_state, attention, rotate, load

    def temporal(att, x, pos, ck, cv, mask):
        rows, steps, dim = x.shape
        z = att.norm(x)
        q, k, v = att.to_qkv(z).reshape(rows, steps, 3, att.heads, -1).permute(2, 0, 3, 1, 4).unbind()
        q = rotate(q, att.rotary_embed, pos)
        k = rotate(k, att.rotary_embed, pos)
        scores = torch.cat([q @ ck, q @ k.transpose(-1, -2)], -1)
        prob = (scores * (q.shape[-1] ** -0.5) + mask).softmax(-1)
        out = prob[..., :-steps] @ cv + prob[..., -steps:] @ v
        gated = out * att.to_gates(z).permute(0, 2, 1).unsqueeze(-1).sigmoid()
        return x + att.to_out(gated.transpose(1, 2).reshape(rows, steps, dim)), k, v

    class Batch(Step):
        def forward(self, frame, pos, *state):
            old = pos[0]-1 - (pos[0]-1-torch.arange(self.R)) % self.R
            slots = torch.cat([old, pos])[None, :]
            age = pos[:, None] - slots
            mask = torch.where((slots >= 0) & (age >= 0) & (age < self.R), 0., -1e30)
            keys, values, convs = [], [], []

            def layer(i, att, x):
                y, k, v = temporal(att, x, pos, state[4+i], state[13+i], mask)
                keys.append(k)
                values.append(v)
                return y

            def conv(i, block, x):
                z = torch.cat([state[i], x], -1)
                convs.append(z[..., -2:])
                c = block.conv2d.conv
                return conv2d(z, c.weight, stride=c.stride)

            front = self.m.frontend
            stem = front.stem
            x = stem.bn1d(frame.T[None]).unsqueeze(1)
            x = stem.activation(stem.bn2d(conv(0, stem, x)))
            for i, block in enumerate(front.blocks):
                p = block.partial
                y = x[0].permute(2, 1, 0)
                y = y + attention(p.attnF, y, torch.arange(y.shape[1]))[0]
                y = layer(i, p.attnT, (y+p.ffF(y)).transpose(0, 1))
                z = (y+p.ffT(y)).permute(2, 0, 1)[None]
                x = block.activation(block.norm(conv(i+1, block, z)))
            x = front.linear(x.permute(0, 3, 1, 2).flatten(2))
            blocks = self.m.transformer_blocks
            for i, (att, ff) in enumerate(blocks.layers, 3):
                x = layer(i, att, x)
                x = x + ff(x)
            logits = self.m.task_heads(blocks.norm(x))
            return (logits['beat'], logits['downbeat'], *keys, *values, *convs)

    model, _ = load('live')
    step = Batch(model).eval()
    args = (torch.zeros(n, 128), torch.arange(n), *initial_state(step))
    torch.onnx.export(step, args, str(path), input_names=names, opset_version=18,
                      dynamo=True, external_data=False)


def runner(path, backend):
    if backend == 'tract':
        import tract
        graph = tract.onnx().load(str(path)).into_model().into_runnable()
        return lambda feed: [v.to_numpy() for v in graph.run([feed[k] for k in names])]
    import onnxruntime as ort
    opt = ort.SessionOptions()
    opt.inter_op_num_threads = opt.intra_op_num_threads = 1
    sess = ort.InferenceSession(str(path), opt, providers=['CPUExecutionProvider'])
    return lambda feed: sess.run(None, feed)


def stream(run, n, spec, ref):
    with np.load(ref) as src:
        ring = int(src['R'])
        state = {k: src[k] for k in names[2:]}
    beats, downs, times = [], [], []
    for i in range(0, len(spec), n):
        frame = spec[i:i+n]
        if len(frame) < n:
            frame = np.pad(frame, ((0, n-len(frame)), (0, 0)))
        start = time.process_time()
        pos = np.arange(i, i+n, dtype=np.int64)
        out = run(dict(frame=frame, pos=pos, **state))
        # Basic slices keep cache writes contiguous, including at ring wrap.
        for j in range(n):
            slot = (i+j) % ring
            for l in range(9):
                state[f'k{l}'][..., slot] = out[2+l][:, :, j]
                state[f'v{l}'][:, :, slot] = out[11+l][:, :, j]
        for l in range(4):
            state[f'conv{l}'] = np.ascontiguousarray(out[20+l])
        times.append(time.process_time()-start)
        beats.extend(out[0][0])
        downs.extend(out[1][0])
    return np.asarray(beats[:len(spec)]), np.asarray(downs[:len(spec)]), np.mean(times[2:])


if __name__ == '__main__':
    M, D = map(Path, sys.argv[1:3])
    sys.path.insert(0, str(M/'live/scripts'))
    ref = M/'live/tmp/live-onnxref.npz'
    n, action = int(sys.argv[3]), sys.argv[4]
    fp = M/'live/tmp/live.onnx' if n == 1 else D/f'live{n}.onnx'
    quant = D/f'live{n}-q.onnx'
    if action == 'export':
        if n > 1:
            export(n, fp)
        from onnxruntime.quantization import quantize_dynamic, QuantType
        quantize_dynamic(str(fp), str(quant), op_types_to_quantize=['MatMul', 'Gemm'],
                         weight_type=QuantType.QInt8)
    else:
        path = quant if action.endswith('-q') else fp
        src = np.load(ref)
        b, _, cpu = stream(runner(path, action.split('-')[0]), n, src['spect'], ref)
        print(json.dumps(dict(name=path.stem, runtime=action, n=n, ms=cpu*1000,
                              core=cpu*5000/n, error=max(abs(b-src['full'])).item(),
                              rss=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss/1024,
                              mib=path.stat().st_size/2**20, load=os.getloadavg()[0])))
