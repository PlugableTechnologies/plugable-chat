#!/usr/bin/env python3
"""Put pictures taken by the picture scripts into docs/images/guide/: add-pictures.py <shots-dir> [name ...]

Take them from a build that carries the release's label: the title bar and Settings name the build. Needs Pillow.
"""
import json
import sys
from pathlib import Path

from PIL import Image

OUT = Path(__file__).resolve().parents[2] / "docs" / "images" / "guide"

src = Path(sys.argv[1])
OUT.mkdir(parents=True, exist_ok=True)
for side in sorted(src.glob("*.json")):
    if sys.argv[2:] and side.stem not in sys.argv[2:]:
        continue
    info = json.loads(side.read_text())
    shot = Image.open(side.with_suffix(".png")).convert("RGBA")
    im = Image.new("RGB", shot.size, "white")  # a window's rounded corners are transparent
    im.paste(shot, mask=shot.getchannel("A"))
    if im.width > 1600:
        im = im.resize((1600, round(im.height * 1600 / im.width)), Image.LANCZOS)
    im.quantize(256, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE).save(OUT / f"{side.stem}.png", optimize=True)
    (OUT / f"{side.stem}.json").write_text(json.dumps(info, indent=2) + "\n")
    print("added", side.stem)
