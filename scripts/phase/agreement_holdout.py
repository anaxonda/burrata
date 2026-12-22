"""Independent 60 s controls. Write only to a new scratch directory."""
import json
import sys
from pathlib import Path

import numpy as np
from scipy.signal import lfilter

second = "--second" in sys.argv[2:]
root = Path(sys.argv[1]) / "pcm"
root.mkdir(parents=True)
rate = 22050
t = np.arange(60 * rate) / rate
for family, name in enumerate(["choir", "organ", "bowed", "wind", "voice", "piano"]):
    for seed in range(8 if second else 6):
        rng = np.random.default_rng((456187 if second else 920134) + 100 * family + seed)
        x = np.zeros_like(t)
        beats = []
        if name in ("choir", "organ", "bowed"):
            # Doubled sustained notes with independently moving partials.
            base = rng.uniform(82, 165)
            ratios = (1, 1.2, 1.5, 1.8) if second else (1, 1.25, 1.5, 2)
            for ratio in ratios:
                for _ in range(2):
                    hz = base * ratio + rng.uniform(-2, 2)
                    speed = rng.uniform(4, 6)
                    depth = dict(choir=.28, organ=.01, bowed=.46)[name]
                    phase = 2*np.pi*hz*t + depth*np.sin(2*np.pi*speed*t)
                    env = np.interp(t, np.linspace(0,60,13), rng.uniform(.1,1,13))
                    for h in range(1, 6):
                        gain = dict(choir=1/h**2, organ=(1 if h%2 else .1)/h, bowed=1/h)[name]
                        if second:
                            # Alternate registrations, emphasise the upper partials.
                            gain *= (1.6 if h in (2, 3) else .7)
                        x += env * gain * np.sin(h*phase + rng.uniform(0,6))
        elif name == "wind":
            for pole in (.95, .99, .995):
                noise = lfilter([1-pole], [1,-pole], rng.normal(size=len(t)))
                env = np.interp(t, np.linspace(0,60,28), rng.random(28))
                if second:
                    noise = lfilter([1,-.93], [1], noise)
                x += env**3 * noise
        else:
            at = .5
            while at < 60:
                start = int(at*rate)
                u = t[:min(2*rate, len(t)-start)]
                if name == "voice":
                    dur = rng.uniform(.06,.45)
                    hz = rng.uniform(95,240)
                    tone = np.sin(2*np.pi*hz*u*(1+.2*u)) + .2*rng.normal(size=len(u))
                    if second:
                        tone += .65*np.sin(4*np.pi*hz*u) + .35*np.sin(6*np.pi*hz*u)
                    env = np.sin(np.pi*np.minimum(1,u/dur))**2
                    at += dur + rng.exponential(.1)
                else:
                    beats.append(at)
                    hz = 110 * 2**(rng.choice([0,4,7,12,16,19,24])/12)
                    tone = sum(np.sin(2*np.pi*hz*k*(1+.0003*k*k)*u)/k for k in range(1,8))
                    if second:
                        tone += .3*np.sin(2*np.pi*hz*1.503*u)
                    env = (1-np.exp(-u/.025))*np.exp(-u/rng.uniform(.35,.8))
                    at += rng.uniform(.28,1.55)
                x[start:start+len(u)] += tone * env * rng.uniform(.3,1)
        key = f"{name}-{seed}"
        (x * (27000/np.max(np.abs(x)))).astype("<i2").tofile(root / f"{key}.raw")
        print(json.dumps(dict(id=key, beats=beats, dur=60, kind="holdout", group="nopulse")))
