"""Single-core benchmark. Generated surface plus a distant, low-overlap scan."""
from fixture import pcd
import json
from pathlib import Path
import resource
import statistics
import subprocess
import sys
import tempfile
from time import perf_counter

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    ref = [(i*.02, j*.02, 1.) for i in range(400) for j in range(250)]
    sample = [(x, y, 1.12 if 1.5<x<2.5 and 2.5<y<3.5 else 1.01) for x,y,z in ref]
    (root / "reference").write_bytes(pcd(ref))
    (root / "scan").write_bytes(pcd(sample))
    worker = subprocess.Popen([sys.argv[1], "--worker"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
    try:
        def run():
            t = perf_counter()
            worker.stdin.write(f"{root} 50 200 .031 20 4 150 -100000 100000 0 0\n")
            worker.stdin.flush()
            out = json.loads(worker.stdout.readline())
            return out, perf_counter()-t

        times = []
        for _ in range(11):
            report, t = run()
            assert report["selected"] == 49 * 49 and report["cluster_count"] == 1
            times.append(t)
        print("100k + 100k points, cold %.3fs, warm mean %.3fs, warm P95 %.3fs" %
              (times[0], statistics.mean(times[1:]), max(times[1:])))
        (root / "scan").write_bytes(pcd([(x+50,y,1.0) for x,y,z in ref[:2000]]))
        report, _ = run()
        assert report["selected"] == 0 and report["cluster_count"] == 0
    finally:
        worker.stdin.close()
        assert worker.wait(timeout=10) == 0
    print("low overlap PASS, worker peak RSS KiB", resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
