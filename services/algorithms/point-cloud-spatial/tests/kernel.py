"""Offline deterministic CLI tests, including tile and ROI boundaries."""
import csv
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

exe = str(Path(sys.argv[1]).resolve())
header = b"VERSION .7\nFIELDS intensity z y x\nSIZE 4 4 4 4\nTYPE F F F F\nWIDTH 5\nHEIGHT 1\nPOINTS 5\nDATA "
points = [(1, 0, 0, -16), (2, 0, 0, -0.125), (3, 0, 0, 0),
          (4, 0, 0, 0.125), (5, 0, 0, 16)]
binary = b"".join(struct.pack("<4f", *p) for p in points)
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    def run(*args, code=0):
        r = subprocess.run([exe, *map(str, args)], cwd=root)
        assert r.returncode == code, (args, r.returncode)

    for mode, body in [("binary", binary), ("ascii", "".join("%d %d %d %.4f\n" % p for p in points).encode())]:
        (root/"input").write_bytes(header + mode.encode() + b"\n" + body)
        run("build", "input", mode, 16)
        for lod in range(4):
            run("query", mode, lod, -16, -1, -1, 16, 1, 1)
            data = (root/"cloud.pcd").read_bytes().split(b"DATA binary\n")[1]
            rows = list(struct.iter_unpack("<4f", data))
            assert rows == [p[::-1] for p in points[:3 if lod else 4]]
            assert json.loads((root/"stats.json").read_bytes())["tiles"] == 2
            tiles = list(csv.DictReader((root/"tiles.csv").read_text().splitlines()))
            assert [int(r["first_point"]) for r in tiles] == [0, 2]
        run("query", mode, 0, 17, 1, 1, 30, 5, 5)
        assert json.loads((root/"stats.json").read_bytes())["output_points"] == 0
        run("query", mode, 4, -1, -1, -1, 1, 1, 1, code=2)
    for i, bad in enumerate([binary[:-1], binary+b"!", struct.pack("<f",float("nan"))+binary[4:]]):
        (root/"bad").write_bytes(header+b"binary\n"+bad)
        run("build", "bad", str(i), 16, code=2)
print("PASS ASCII/binary XYZI, negative tiles, half-open ROI, all LODs, empty ROI, malformed input")
