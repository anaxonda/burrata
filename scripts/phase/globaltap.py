"""Offline replay. See docs/beat-phase-evaluation.md for inputs and order."""
import json
import os
import resource
import subprocess
import sys
import time
from functools import lru_cache
from pathlib import Path
import numpy as np
from statistics import mean, median
from collections import defaultdict
from tempfile import TemporaryDirectory

G, M, D = map(Path, sys.argv[1:4])
split, action = sys.argv[4:6]
rate = 22050


def read(p):
    return json.loads(p.read_text())


def rows(p):
    return list(map(json.loads, p.read_text().splitlines()))


def save(p, v):
    p.write_text(json.dumps(v, default=lambda a: a.tolist()))


def prepare():
    items = []
    if split in ('development', 'heldout'):
        align = read(G/'align.json')
        for i, k in enumerate(read(G/'split.json')[split]):
            if action == 'stage':
                # Precompute development predictions while alignment is pending.
                assert split == 'development'
                if not (G/f'clips/{k}.flac').is_file():
                    continue
            elif align.get(k, {}).get('zero', 0) < .6:
                continue
            b = np.loadtxt(G/f'repo/data/annotations/globalmood200/{k}.beats', ndmin=2)[:, 0]+30
            items.append(dict(id=f'{split}{i}', group=split, beats=b, path=str(G/f'clips/{k}.flac')))
    elif split == 'list':
        for i, x in enumerate(read(G/'list/index.json')):
            items.append(dict(id='list'+str(i), group=x['kind'], beats=[], path=str(G/'list'/(x['name']+'.flac'))))
    elif split == 'aux':
        for x in read(M/'results/items.json'):
            if x['kind'] == 'real' and not x['verified']:
                continue
            if x['group'] == 'nopulse':
                continue
            items.append(dict(id=x['id'], group='Beatles' if x['kind'] == 'real' else x['group'], beats=x['beats'], path=str(M/f"tmp/root/pcm/{x['id']}.raw")))
        for f, folder in [('g', 'audio'), ('new', 'new')]:
            for x in rows(D.parent/f'round/{f}.in'):
                items.append(dict(id=x['id'], group='guitar' if f == 'g' else ('piano' if x['beats'] else 'free'), beats=x['beats'], path=str(D.parent/f"round/{folder}/pcm/{x['id']}.raw")))
    return items


def pcm(path):
    if str(path).endswith('.raw'):
        return np.fromfile(path, '<i2')
    cmd = ['ffmpeg', '-v', 'error', '-threads', '1', '-i', str(path),
           '-ac', '1', '-ar', '22050', '-f', 's16le', '-']
    return np.frombuffer(subprocess.check_output(cmd), '<i2')


def rust(x, exe, mode):
    with TemporaryDirectory(dir=D) as d:
        p = Path(d)/'pcm'
        p.mkdir()
        x.tofile(p/'clip.raw')
        return json.loads(subprocess.check_output([D/exe, d, mode], input=b'{"id":"clip"}\n'))


def display(polls, dur):
    data = ''.join(json.dumps(dict(id=k, window=12, cadence=3, duration=dur, cost=0, polls=v))+'\n' for k, v in polls.items())
    proc = subprocess.check_output(['node', 'scripts/phase/trailing.mjs', '--gate'], input=data.encode())
    return {x['id']:x['beats'] for x in map(json.loads, proc.splitlines())}


def native(item, x):
    g = rust(x, 'base', 'grid')
    out = dict(grid=[g['grid'] if (g['confidence'] or 0) >= .60 else [], g['gridCost']])
    polls = {}
    cost = {}
    for exe in ['base', 'bc']:
        z = rust(x, exe, 'production')
        polls[exe] = z['polls']
        cost[exe] = z['cost']
    for k, b in display(polls, len(x)/rate).items():
        out[k] = [b, cost[k]]
    return dict(scores=out, polls=polls)


def match(a, b):
    i = j = n = 0
    while i < len(a) and j < len(b):
        if abs(a[i]-b[j]) <= .07:
            n += 1
            i += 1
            j += 1
        elif a[i] < b[j]:
            i += 1
        else:
            j += 1
    return n


def score(reference, beats, lo, hi):
    """One-to-one F at 70 ms. Only transform the reference for metrical scores."""
    def cut(times):
        return [t for t in times if lo <= t <= hi]

    emitted = cut(beats)
    annotated = cut(reference)

    def f(times):
        return 200 * match(times, emitted) / max(1, len(times) + len(emitted))

    mid = [(a+b)/2 for a, b in zip(reference, reference[1:])]
    octave = max(f(annotated), f(cut(reference[::2])), f(cut(reference[1::2])),
                 f(cut(sorted(reference + mid))))
    wrong = (len(emitted) - match(annotated, emitted)) * 60 / (hi-lo)
    return [f(annotated), octave, f(cut(mid)), wrong, beats[0] if len(beats) else None]


def sample(items):
    # Fixed positions, independent of scores. Cover each player and each timbre.
    counts = defaultdict(int)
    for item in items:
        group = item['group']
        n = counts[group]
        counts[group] += 1
        if (split != 'aux'
                or (group == 'guitar' and n % 60 in (10, 35))
                or (group == 'free' and n % 8 in (0, 4))
                or (group == 'Beatles' and n % 4 == 0)
                or (group in ('drums', 'weak') and n % 2 == 0)):
            yield item


def run_count(method, duration):
    if method == 'grid' or method.startswith('whole'):
        return 1
    frames = int(duration*50) + 1
    if method.startswith('live'):
        return frames
    if method.startswith('q4'):
        return (frames + 3) // 4
    start = 9 if method.startswith('small') else 6
    return len(range(start, int(np.ceil(duration)), 3))


def table(items, suffix=''):
    if split in ('staged', 'list'):
        return
    data = defaultdict(list)
    for x in items:
        for file in D.glob(x['id'] + '.*.json'):
            result = read(file)
            dur = result['dur']
            scores = result['scores']
            if 'live' in scores:
                # Delivery sensitivity with a centred FFT and one-frame ORT cost.
                beats, _ = scores['live']
                latency = 0.00689
                shifted = [t + 512/rate + latency for t in beats]
                scores['live-delivered'] = shifted, latency * run_count('live', dur)
            for method, (beats, cost) in scores.items():
                calls = run_count(method, dur)
                if split in ('development', 'heldout'):
                    windows = [('paper', 40, 55), ('full', 30, 60)]
                else:
                    whole = method.startswith('whole') or method == 'grid'
                    windows = [(x['group'], 0 if whole else 5, dur)]
                for group, lo, hi in windows:
                    row = score(x['beats'], beats, lo, hi)
                    data[group, method].append(row + [cost, dur, calls])

    with open(D/f'{split}{suffix}.csv', 'w') as f:
        print('group,method,n,F,oct,off,wrong,first,ms,cpu,empty', file=f)
        for (group, method), rows in sorted(data.items()):
            cols = list(zip(*rows))
            first = [t for t in cols[4] if t is not None]
            vals = [mean(c) for c in cols[:4]]
            vals.extend([median(first) if first else -1, 1000*sum(cols[5])/sum(cols[7]),
                         100*sum(cols[5])/sum(cols[6]), len(rows)-len(first)])
            print(group, method, len(rows), *(round(v, 3) for v in vals), sep=',', file=f)



@lru_cache(None)
def session(file):
    import onnxruntime as ort
    o = ort.SessionOptions()
    o.intra_op_num_threads = o.inter_op_num_threads = 1
    return ort.InferenceSession(str(file), o, providers=['CPUExecutionProvider'])


def quant():
    from onnxruntime.quantization import quantize_dynamic, QuantType
    quantize_dynamic(str(M/'models/beat_this-small0.onnx'), str(D/'small-int8.onnx'),
                     op_types_to_quantize = ['MatMul', 'Gemm'], weight_type = QuantType.QInt8)


@lru_cache(None)
def frontend():
    import torch, torchaudio
    torch.set_num_threads(1)
    torch.set_num_interop_threads(1)
    mel = torchaudio.transforms.MelSpectrogram(
        sample_rate=22050, n_fft=1024, hop_length=441, f_min=30, f_max=11000,
        n_mels=128, mel_scale='slaney', normalized='frame_length', power=1)
    return lambda x:torch.log1p(1000*mel(torch.from_numpy(x)).T).numpy()

sys.path.insert(0, str(M/'scripts'))
from decode import peaks
clock = time.process_time


def infer(s, spec):
    return s.run(None, {'spect':spec[None]})[0][0]


def full(s, spec):
    n = len(spec)
    logits = np.full(n, -1000, np.float32)
    starts = list(range(-6, n-6, 1488))
    if n > 1488:
        starts[-1] = n-1494
    for st in reversed(starts):
        v = np.pad(spec[max(0, st):st+1500], ((max(0, -st), max(0, min(6, st+1500-n))), (0, 0)))
        p = infer(s, v)
        lo, hi = st+6, st+len(p)-6
        logits[max(0, lo):min(hi, n)] = p[6:-6][max(-lo, 0):][:min(hi, n)-max(lo, 0)]
    return logits


def order(item, x):
    x = x.astype(np.float32)/32768
    extract = frontend()
    out = {}
    for tag, path in [('fp', M/'models/beat_this-small0.onnx'), ('q', D/'small-int8.onnx')]:
        s = session(path)
        t = clock()
        logits = full(s, extract(x))
        c = clock()-t
        out['whole-'+tag] = [peaks(logits, 0), clock()-t]
        if tag == 'fp':
            a = 1/(1+np.exp(-logits.clip(-50, 50)))
            r = json.loads(subprocess.check_output([D/'fit', '.', 'activation'], input=(json.dumps(dict(activation=a.tolist()))+'\n').encode()))
            out['whole-fit'] = [r['beats'], c+r['cost']]
    return dict(scores=out)


def estimate(a, duration, skip):
    b = peaks(a[:len(a)-skip], 0)
    b = b[b >= duration-7-skip/50]
    if len(b) < 4:
        return None
    j, i = np.tril_indices(len(b), -1)
    p = float(np.median((b[j]-b[i])/(j-i)))
    if not 40 <= 60/p <= 260:
        return None
    intercept = np.median(b-np.arange(len(b))*p)
    reg = np.mean(abs(np.diff(b)/p-1) < .12)
    confidence = float(reg*np.mean(1/(1+np.exp(-a[np.rint(b*50).astype(int)]))))
    return dict(trailingGrid=True, confidence=confidence, beatPhaseConfidence=confidence,
                bpm=60/p, lastBeatAgoMs=float((duration-intercept)%p*1000), windowSeconds=duration)


def small(item, x):
    x = x.astype(np.float32)/32768
    s = session(M/'models/beat_this-small0.onnx')
    front = frontend()
    trims = [0, 3, 6, 12, 25] if split != 'heldout' else [read(D/'trim')]
    poll = {f'small{n}':[None] for n in trims}
    cost = dict.fromkeys(poll, 0.)
    times = []
    for end in range(9, int(np.ceil(len(x)/rate)), 3):
        t = clock()
        a = infer(s, front(x[max(0, end-12)*rate:end*rate]))
        elapsed = clock()-t
        for n in trims:
            t = clock()
            k = f'small{n}'
            poll[k].append(estimate(a, min(end, 12), n))
            dt = elapsed+clock()-t
            cost[k] += dt
            if n == trims[0]:
                times.append(dt)
    return dict(scores={k:[v, cost[k]] for k, v in display(poll, len(x)/rate).items()}, polls=poll, times=times)


def causal(item, x):
    import models_live as lm
    m, shift = load_live()
    t = clock()
    a, d = lm.logits(m, x.astype(np.float32)/32768)
    b = lm.pulses(a, d, shift, 'live')
    return dict(scores={'live':[b, clock()-t]})


@lru_cache(None)
def load_live():
    import models_live as lm
    return lm.load('live')
sys.path.insert(0, str(M/'live/scripts'))


@lru_cache(None)
def batch_session():
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import live_batch
    return live_batch, live_batch.runner(D/'live4-q.onnx', 'ort')


def batch(item, x):
    """Streaming cost substudy. Score timestamps and earliest delivery separately."""
    if item['group'] in ('development', 'heldout') and int(item['id'][len(item['group']):]) % 5:
        return dict(scores={})
    import models_live as lm
    _, shift = load_live()
    module, run = batch_session()
    start = clock()
    mel = lm.spect(x.astype(np.float32)/32768).numpy()
    a, d, step = module.stream(run, 4, mel, M/'live/tmp/live-onnxref.npz')
    b = lm.pulses(a, d, shift, 'live')
    cpu = clock()-start
    # Wait for the last centred STFT frame in each block, then infer.
    delivered = (np.rint(b*50)//4*4+3)/50 + 512/rate + step
    live = read(D/f"{item['id']}.causal.json")['scores']['live']
    return dict(scores={'q4': [b, cpu], 'q4-delivered': [delivered, cpu], 'live-paired': live})


def hybrid(item, x):
    name = item['id']
    ref = read(D/f'{name}.native.json')
    ml = read(D/f'{name}.small.json')
    trim = read(D/'trim')
    s = ml['polls'][f'small{trim}']
    mask = rust(x, 'fit', 'contrast')
    bc = ref['polls']['bc']
    assert len(mask) == len(s) == len(bc)
    hybrid = [a if m else b for m, a, b in zip(mask, s, bc)]
    duration = len(x)/rate
    extra = sum(t for t, use in zip(ml['times'], mask[1:]) if use)
    return dict(scores={'hybrid':[display({'h':hybrid}, duration)['h'], ref['scores']['bc'][1]+extra]}, fraction=mean(mask[1:]))


def memory(polls):
    bins = np.arange(40, 261)
    prior = np.zeros_like(bins, dtype=float)
    result = []
    for x in polls:
        prior *= .88
        if not x or not x.get('trailingGrid'):
            result.append(x)
            continue
        x = x.copy()
        bpm = x['bpm']
        mode = bins[prior.argmax()]
        if prior.max() > 1.4 and abs(abs(np.log2(mode/bpm))-1) < .05:
            # Abstain on an octave challenge until old evidence fades.
            result.append(None)
            continue
        near = abs(bins/bpm-1) < .025
        if prior[near].sum() > 0:
            x['bpm'] = .8*bpm+.2*np.average(bins[near], weights=prior[near])
        prior += x['confidence']*np.exp(-.5*((bins/bpm-1)/.015)**2)
        result.append(x)
    return result


def radio(items):
    assert split == 'development'
    x = np.array([], np.float32)
    trans = []
    refs = []
    for i, it in enumerate(items):
        y = pcm(it['path'])[30*rate:60*rate].astype(np.float32)
        if len(y) != 30*rate:
            continue
        n = (3+i%4)*rate if len(x) else 0
        offset = (len(x)-n)/rate
        r = np.array(it['beats'])-30+offset
        if n:
            fade = np.linspace(0, 1, n)
            x[-n:] = x[-n:]*(1-fade)+y[:n]*fade
            trans.append((offset+n/rate/2, refs[-1], r))
        refs.append(r)
        x = np.concatenate((x, y[n:]))
    x = x.astype('<i2')
    result = {}

    for exe in ('base', 'bc'):
        z = rust(x, exe, 'production')
        p = z['polls']
        t = clock()
        pm = memory(p)
        extra = clock()-t
        for k, b in display({exe:p, exe+'-memory':pm}, len(x)/rate).items():
            stats = []
            for cut, old, new in trans:
                # Assign the stronger song at the midpoint of each fade.
                r = list(old[old < cut])+list(new[new >= cut])
                emitted = [t for t in b if cut <= t < cut+20]
                period = median(np.diff(old[-7:]))
                stale = [t-cut for t in emitted if abs((t-old[-1]+period/2)%period-period/2) <= .07 and min(abs(new-t)) > .07]
                # Last old-only hit before first four consecutive correct beats.
                lock = next((a-cut for j, a in enumerate(emitted[:-3])
                             if match(new, emitted[j:j+4]) == 4
                             and emitted[j+3]-a < 3.6*median(np.diff(new))), None)
                window = score(r, b, cut-3, cut+9)
                old_end = max([t for t in stale if lock is None or t < lock] or [0])
                stats.append(dict(lock=lock, old=old_end, wrong=window[3], F=window[0]))
            locks = [s['lock'] for s in stats if s['lock'] is not None]
            result[k] = dict(n=len(stats), lock=median(locks or [-1]),
                             miss=len(stats)-len(locks), old=mean(s['old'] for s in stats),
                             wrong=mean(s['wrong'] for s in stats), F=mean(s['F'] for s in stats),
                             cost=z['cost']+(extra if k.endswith('memory') else 0),
                             duration=len(x)/rate)
    save(D/'radio.json', result)
    print(result)


def agreement(items):
    """Pairwise agreement only. Empty + empty counts as silence, never a hit."""
    output = defaultdict(list)
    for x in items:
        files = list(D.glob(x['id']+'.*.json'))
        scores = {k:b for f in files for k, (b, _) in read(f)['scores'].items()}
        for a, b in [('base', 'bc'), ('grid', 'bc'), ('live', 'bc'), ('grid', 'live')]:
            if a not in scores or b not in scores:
                continue
            v, w = scores[a], scores[b]
            both = [t for t in v if t >= 12], [t for t in w if t >= 12]
            count = sum(map(len, both))
            output[x['group'], a, b].append(200*match(*both)/count if count else None)
    with open(D/'agreement.csv', 'w') as f:
        print('kind,left,right,n,both_silent,agreement', file=f)
        for key, values in sorted(output.items()):
            active = [v for v in values if v is not None]
            print(*key, len(values), len(values)-len(active), round(mean(active), 2) if active else '-', sep=',', file=f)


def freeze(items):
    """Pick once, before scoring any held-out file."""
    assert split == 'development' and not (D/'heldout.items').exists()
    scores = defaultdict(list)
    for x in items:
        data = read(D/f"{x['id']}.small.json")
        for name, (beats, _) in data['scores'].items():
            scores[int(name[5:])].append(score(x['beats'], beats, 40, 55)[0])
    best = max(scores, key=lambda n: (mean(scores[n]), -n))
    print('Dropped frames', best)
    save(D/'trim', best)


def verify(items):
    assert split == 'development'
    x = pcm(items[0]['path'])
    for exe, mode in [('base', 'production'), ('fit', 'production'), ('base', 'grid')]:
        # ru_maxrss for an exec'd process from /proc, sampled while running.
        with TemporaryDirectory(dir=D) as d:
            p = Path(d)/'pcm'
            p.mkdir()
            x.tofile(p/'clip.raw')
            with subprocess.Popen([D/exe, d, mode], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
                child.stdin.write(b'{"id":"clip"}\n')
                child.stdin.close()
                rss = 0
                import select
                while child.poll() is None:
                    try:
                        status = Path(f'/proc/{child.pid}/status').read_text()
                        if 'VmHWM:' in status:
                            rss = max(rss, int(status.split('VmHWM:')[1].split()[0]))
                    except FileNotFoundError:
                        pass
                    if select.select([child.stdout], [], [], 0)[0]:
                        break
                    time.sleep(.003)
                data = json.load(child.stdout)
                print(exe, mode, rss)
                if exe == 'fit':
                    assert data['polls'] == read(D/f"{items[0]['id']}.native.json")['polls']['bc']


def parity(item, x):
    # Require the cleaned-up binary to match the original development replay
    # on every poll including abstentions and fallback estimates.
    assert split == 'development'
    previous = read(D/f"{item['id']}.native.json")['polls']['bc']
    candidate = rust(x, 'bc', 'production')
    assert candidate['polls'] == previous, item['id']
    return dict(scores={}, cost=candidate['cost'])


def suite(item, x):
    for f in (native, order, small, causal, hybrid, batch):
        if f == hybrid and split != 'heldout':
            continue
        target = D/f"{item['id']}.{f.__name__}.json"
        if not target.exists():
            row = f(item, x)
            row.update(dur=len(x)/rate, load=os.getloadavg()[0], rss=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
            save(target, row)
    return dict(scores={})


def report(items):
    """Paired per-clip changes. Resample clips, never individual beats."""
    assert split in ('development', 'heldout')
    small_model = f"small{read(D/'trim')}"
    rng = np.random.default_rng(332)
    delta = defaultdict(list)
    mask, loads = [], []
    for item in items:
        name = item['id']
        predictions = read(D/f'{name}.native.json')['scores']
        mask.append(read(D/f'{name}.hybrid.json')['fraction'])
        for stage in ('order', 'small', 'causal'):
            result = read(D/f'{name}.{stage}.json')
            loads.append(result['load'])
            predictions.update(result['scores'])
        for window, lo, hi in [('paper', 40, 55), ('full', 30, 60)]:
            def f(key):
                return score(item['beats'], predictions[key][0], lo, hi)[0]
            for a, b in [('base', 'bc'), ('grid', 'whole-fp'), ('whole-fp', 'whole-q'),
                         ('whole-fp', 'whole-fit'), ('bc', small_model), (small_model, 'live')]:
                delta[window, a, b].append(f(b)-f(a))
    print(split, 'hybrid fraction', mean(mask), 'load', np.percentile(loads, [0, 50, 100]))
    with open(D/f'{split}-paired.csv', 'w') as out:
        print('window,from,to,n,delta,lower,upper', file=out)
        for key, values in delta.items():
            means = rng.choice(values, size=(10000, len(values))).mean(axis=1)
            bounds = np.percentile(means, [2.5, 97.5])
            print(*key, len(values), round(mean(values), 3), *bounds.round(3), sep=',', file=out)


def main():
    if action == 'quant':
        return quant()
    manifest = D/f'{split}.items'
    if action == 'stage':
        assert split == 'development'
        save(D/'staged.items', prepare())
        return
    if action == 'prepare':
        if split == 'heldout' and (manifest.exists() or not (G/'READY').exists()
                                   or not (D/'trim').exists()):
            raise ValueError('One final holdout pass requires READY and a frozen trim')
        items = prepare()
        save(manifest, items)
        print(split, len(items))
        return
    items = read(manifest)
    if action in ('radio', 'verify', 'agreement', 'freeze', 'report'):
        return globals()[action](items)
    if action == 'table':
        if split == 'aux':
            table(list(sample(items)), '-sample')
            for which in ('development-', 'heldout-'):
                table([x for x in items if x['id'].startswith(which)], '-'+which[:-1])
        return table(items)
    if action not in ('native', 'order', 'small', 'causal', 'batch', 'hybrid', 'suite', 'parity'):
        raise ValueError(action)
    if action != 'native':
        items = list(sample(items))
    if len(sys.argv) > 6:
        items = items[int(sys.argv[6])::2]
    for i, it in enumerate(items):
        file = D/f"{it['id']}.{action}.json"
        if file.exists() and action != 'hybrid':
            continue
        x = pcm(it['path'])
        res = globals()[action](it, x)
        res.update(dur=len(x)/rate, load=os.getloadavg()[0], rss=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
        save(file, res)
        if i%25 == 0:
            print(split, action, i, flush=True)
    if len(sys.argv) == 6:
        table(items)


if __name__ == '__main__':
    main()
