#!/usr/bin/env python3
"""Rebuild the bundled interface fonts from the upstream files (needs fontTools with brotli).

    python3 -I scripts/dev/subset-fonts.py DIR

DIR holds, unchanged:
  InterVariable.ttf, InterVariable-Italic.ttf   from Inter-4.1.zip, github.com/rsms/inter/releases/tag/v4.1
  atk.ttf, atk-italic.ttf                       fonts/variable/AtkinsonHyperlegibleNext[-Italic][wght].ttf of
                                                github.com/googlefonts/atkinson-hyperlegible-next at 7925f50f649b
                                                (that repository publishes no releases)
Each output keeps Latin, Latin Extended, Greek, Cyrillic and Vietnamese as far as the font has them; other scripts
fall back to the system fonts named in style.css. Inter's optical-size axis is fixed at its text size.
"""
import hashlib, io, pathlib, sys
from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

SCRIPTS = ",".join([
    "U+0000-02FF", "U+0300-036F",                              # Latin, Latin Extended-A/B, combining marks
    "U+0370-03FF", "U+1F00-1FFF",                              # Greek
    "U+0400-052F", "U+2DE0-2DFF", "U+A640-A69F",               # Cyrillic
    "U+1D00-1DBF", "U+1E00-1EFF", "U+2C60-2C7F", "U+A720-A7FF",  # Latin Extended Additional, Vietnamese
    "U+2000-206F", "U+20A0-20C0", "U+2100-2122", "U+2190-2199", "U+2212-2215", "U+FEFF", "U+FFFD",
])
FACES = [("InterVariable.ttf", "inter.woff2"), ("InterVariable-Italic.ttf", "inter-italic.woff2"),
         ("atk.ttf", "atkinson-hyperlegible-next.woff2"), ("atk-italic.ttf", "atkinson-hyperlegible-next-italic.woff2")]

source = pathlib.Path(sys.argv[1])
target = pathlib.Path(__file__).resolve().parents[2] / "src" / "assets" / "fonts"
for name, out in FACES:
    font = TTFont(source / name, recalcTimestamp=False)
    if "opsz" in [axis.axisTag for axis in font["fvar"].axes]:
        buffer = io.BytesIO()
        instancer.instantiateVariableFont(font, {"opsz": 14, "wght": (400, 900)}).save(buffer)
        font = TTFont(io.BytesIO(buffer.getvalue()), recalcTimestamp=False)
    options = subset.Options(flavor="woff2", layout_features=["kern", "liga", "calt", "tnum", "case", "ccmp", "locl", "mark", "mkmk", "frac", "numr", "dnom"])
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=subset.parse_unicodes(SCRIPTS))
    subsetter.subset(font)
    font.flavor = "woff2"
    font.save(target / out)
    for path in (source / name, target / out):
        print(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.stat().st_size:>7}  {path.name}")
