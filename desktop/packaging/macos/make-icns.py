#!/usr/bin/env python3
"""Writes Parley.icns from crates/web-api/assets/icon.svg. Needs rsvg-convert.

The tile is inset to Apple's icon grid (an 824 px body on a 1024 px canvas), so it
matches the size of other apps in the Dock. Run it after changing icon.svg.
"""
import pathlib
import re
import struct
import subprocess

HERE = pathlib.Path(__file__).resolve().parent
SVG = (HERE / "../../../crates/web-api/assets/icon.svg").resolve().read_text()
# ICNS entry type and pixel size; each entry holds a PNG.
ENTRIES = [
    ("icp4", 16), ("icp5", 32), ("ic11", 32), ("ic12", 64),
    ("ic07", 128), ("ic13", 256), ("ic08", 256), ("ic14", 512),
    ("ic09", 512), ("ic10", 1024),
]

inner = re.search(r"<svg[^>]*>(.*)</svg>", SVG, re.S).group(1)
inset = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
    f'<g transform="translate(100 100) scale({824 / 256})">{inner}</g></svg>'
)

chunks = b""
for kind, px in ENTRIES:
    png = subprocess.run(
        ["rsvg-convert", "-w", str(px), "-h", str(px)],
        input=inset.encode(), capture_output=True, check=True,
    ).stdout
    chunks += kind.encode() + struct.pack(">I", 8 + len(png)) + png

(HERE / "Parley.icns").write_bytes(b"icns" + struct.pack(">I", 8 + len(chunks)) + chunks)
