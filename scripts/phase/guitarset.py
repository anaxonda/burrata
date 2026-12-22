"""python3 -I guitarset.py READY_DIRECTORY NEW_SCRATCH >items.jsonl

Read only named WAV and JAMS members. Archive paths never become filenames.
Players 00–03 are development and players 04–05 are held out.
"""
import io
import json
import re
import sys
import wave
import zipfile
from pathlib import Path

import numpy as np
from scipy.signal import resample_poly


def members(z, suffix, limit):
    result = {}
    for info in z.infolist():
        if not info.filename.endswith(suffix) or info.filename.startswith("__MACOSX/"):
            continue
        stem = info.filename.split("/")[-1][:-len(suffix)]
        if not re.fullmatch(r"0[0-5]_[a-zA-Z0-9_#-]{1,100}", stem):
            raise ValueError("Unexpected GuitarSet identifier")
        if stem in result or info.file_size > limit or len(result) >= 360:
            raise ValueError("Unexpected size or duplicate identifier")
        result[stem] = info
    return result


source = Path(sys.argv[1])
if not (source / "READY").is_file():
    raise SystemExit("GuitarSet not ready")
root = Path(sys.argv[2])
root.mkdir()
(root / "pcm").mkdir()
with zipfile.ZipFile(source / "annotation.zip") as ann, zipfile.ZipFile(source / "audio_mono-mic.zip") as mic:
    labels = members(ann, ".jams", 16 << 20)
    tracks = members(mic, "_mic.wav", 12 << 20)
    if labels.keys() != tracks.keys() or len(labels) != 360:
        raise ValueError("Incomplete GuitarSet")
    for i, key in enumerate(sorted(labels)):
        player = int(key[:2])
        split = "development" if player < 4 else "heldout"
        name = f"{split}-{i}"
        annotations = json.loads(ann.read(labels[key]))["annotations"]
        beat = next(a for a in annotations if a["namespace"] == "beat_position")
        with wave.open(io.BytesIO(mic.read(tracks[key]))) as audio:
            if (audio.getnchannels(), audio.getsampwidth(), audio.getframerate()) != (1, 2, 44100):
                raise ValueError("Unexpected PCM format")
            pcm = np.frombuffer(audio.readframes(44100 * 120), dtype="<i2")
        mono = resample_poly(pcm.astype(float), 1, 2)
        dur = len(mono) / 22050
        beats = [float(b["time"]) for b in beat["data"] if 0 <= b["time"] < dur]
        if len(beats) < 4 or np.any(np.diff(beats) <= 0):
            raise ValueError("Invalid beat sequence")
        mono.round().clip(-32768, 32767).astype("<i2").tofile(root / "pcm" / (name + ".raw"))
        print(json.dumps(dict(id=name, kind="guitar", group="weak", beats=beats, dur=dur)))
