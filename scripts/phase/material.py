"""Print JSON lines for phase_eval. Offset estimation uses only PCM and labels."""
import json, re, sys
from pathlib import Path
import numpy as np

root = Path(sys.argv[1])

def name(s):
    return re.sub('[^a-z0-9]', '', re.sub(r'\(.*?\)', '', s.lower()))

labels = {name(re.sub(r'^(CD\d+_-_)?\d+_?-_', '', f.stem)): f
          for f in (root/'ann/The_Beatles_Annotations/beat').rglob('*.txt')}
for t in json.loads((root/'refset-local.json').read_text())['tracks']:
    if t['artist'] != 'The Beatles':
        continue
    f = labels.get(name(t['title']))
    if not f:
        print('missing', t['id'], t['title'], file=sys.stderr)
        continue
    beats = np.array([float(l.split()[0]) for l in f.read_text().splitlines() if l.strip()])
    beats -= round(max(0, t['dur']/2-30))
    x = np.fromfile(root/'pcm'/(t['id']+'.raw'), '<i2').astype(float)
    # 5 ms RMS rises, smoothed symmetrically. Search one constant shift,
    # independent of both estimators. Repeated beats make this ambiguous.
    level = np.linalg.norm(x[:len(x)//110*110].reshape(-1,110), axis=1)
    flux = np.convolve(np.maximum(0,np.diff(level,prepend=0)), np.hanning(15), 'same')
    offsets = np.arange(-2,2.001,.005)
    times = beats[(beats>2)&(beats<len(x)/22050-2)]
    score = np.interp(times[:,None]+offsets, np.arange(len(level))*110/22050,flux).sum(axis=0)
    print(json.dumps(dict(id=t['id'],group='Beatles',hold=int(t['id'][1:])%2,
                          beats=beats.tolist(),offset=round(offsets[score.argmax()],3))))

for hold,tempos in enumerate([[60,96,120,156,180],[71,103,127,149,174]]):
    for group in ['swing','soft','sync','drift']:
        for bpm in (tempos if group!='drift' else [118]):
            beats,events=[],[]
            t=.143+.124*hold
            while t<60:
                i=len(beats)
                beats.append(t)
                p=60/(118+4*t/60 if group=='drift' else bpm)
                if not 27<t<33:
                    if group!='sync' or i%8!=3:
                        events.append([t,.8 if i%4==0 else .55,73+hold*14,.028 if group=='soft' else .002,.14])
                    events.append([t+p*(.66 if group=='swing' else .5),.22,4100,.001,.028])
                    if group=='sync' and i%2:
                        events.append([t+.75*p,.5,320,.003,.08])
                t+=p
            print(json.dumps(dict(id=f'{group}{hold}-{bpm}',hold=hold,group=group,beats=beats,events=events,offset=0)))
