"""Generate fresh 60 s negative controls in an empty scratch directory."""
import json
import sys
from pathlib import Path

import numpy as np

root = Path(sys.argv[1]) / "pcm"
root.mkdir(parents=True)
rate = 22050
t = np.arange(60 * rate) / rate
for family in ("pad", "drone", "swell", "ambient", "speech", "rubato"):
    for seed in range(4):
        name = f"{family}-{seed}"
        rng = np.random.default_rng(732051 + seed + 100 * ord(family[-1]) + ord(family[0]))
        x = np.zeros_like(t)
        beats = []
        if family in ("pad", "ambient", "drone"):
            for i in range(8):
                hz = rng.choice([82, 110, 165, 220, 277, 330]) * rng.uniform(.99, 1.01)
                if family == "drone":
                    hz = 55 * (i + 1) + rng.uniform(-.3, .3)
                n = rng.integers(6, 22)
                envelope = np.interp(t, np.linspace(0, 60, n), rng.random(n))
                drift = np.sin(t * rng.uniform(.15, 1.4)) * (5 if family == "ambient" else .2)
                x += envelope * np.sin(2*np.pi*hz*t + drift)
        elif family == "swell":
            for _ in range(11):
                x += rng.normal(size=len(t)) * np.exp(-((t-rng.uniform(0,60))/rng.uniform(.4,4))**2)
        else:
            at = .3
            while at < 60:
                start = int(at*rate)
                u = t[:min(rate*2, len(t)-start)]
                if family == "speech":
                    length = rng.uniform(.04, .28)
                    tone = np.convolve(rng.normal(size=len(u)), np.ones(8), 'same')
                    env = np.sin(np.pi * np.minimum(u / length, 1))**2
                    at += length + rng.exponential(.13)
                else:
                    beats.append(at)
                    hz = rng.choice([110, 165, 196, 247, 294, 330, 440])
                    tone = sum(np.sin(2*np.pi*hz*k*u)/k for k in range(1,6))
                    env = (1-np.exp(-u/.012))*np.exp(-u/rng.uniform(.2, .7))
                    at += rng.uniform(.33,1.3)
                x[start:start+len(u)] += tone * env * rng.uniform(.3,1)
        (x * (27000/np.max(np.abs(x)))).astype("<i2").tofile(root / f"{name}.raw")
        print(json.dumps(dict(id=name, beats=beats, dur=60, kind="holdout", group="nopulse")))
