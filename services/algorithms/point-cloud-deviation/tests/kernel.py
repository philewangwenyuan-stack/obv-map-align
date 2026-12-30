from fixture import *
import subprocess, sys, tempfile
from pathlib import Path

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    a, b = root/"a", root/"b"
    a.write_bytes(pcd(ref))
    b.write_bytes(pcd(scan))
    def run(params, success=True):
        r = subprocess.run([sys.argv[1], a,b,root],input=params.encode(),capture_output=True)
        assert (r.returncode==0)==success, r.stderr
        if success:
            return json.loads(r.stdout)
    verify(run("80 250 .011 3 4 300 0 3 .05 4 0 0 2 0 2 2 0 2"))
    run("10 20 .1 1 3 100 0 3 0 4 0 0 2 2 0 2 2 0",False)
    b.write_bytes(b"not a pcd")
    run("0 20 .1 1 3 100 0 3 0 0",False)
    random.seed(41)
    points = [(random.random(),random.random(),random.random()) for _ in range(500)]
    b.write_bytes(pcd(points))
    result=run("0 100000 .1 1 0 1000 -100000 100000 0 0")
    assert result["inside"]==500
    data=(root/"heatmap.pcd").read_bytes().split(b"DATA binary\n")[1]
    for p,row in zip(points,struct.iter_unpack("<fffffI",data)):
        assert abs(row[4]-min(math.dist(p,q) for q in ref)*1000)<.001
    b.write_bytes((root/"heatmap.pcd").read_bytes())
    assert run("0 0 .1 1 0 1000 -100000 100000 0 0")["selected"]==0
    print("PASS exact nearest, ranges, polygon, clustering, ASCII/binary, invalid data")

