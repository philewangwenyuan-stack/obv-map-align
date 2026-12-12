"""Worker protocol, cache invalidation and deterministic F3 outputs."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

solver, ref, moving, baseline = map(Path, sys.argv[1:])
files = ['result.json', 'aligned.pcd', 'overlay.pcd', 'deviation.pcd']
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    shutil.copyfile(ref, root / "reference_pcd")
    shutil.copyfile(moving, root / "moving_pcd")
    proc = subprocess.Popen([str(solver.resolve()), '--worker'], text=True,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def run(expected, options=None, compare=True):
        for name in files:
            if (root / name).exists():
                (root / name).unlink()
        (root / 'options').write_text(json.dumps(options or {}))
        t = time.monotonic()
        print(root, file=proc.stdin, flush=True)
        reply = proc.stdout.readline().strip()
        pose = time.monotonic()-t
        assert reply == expected, (reply, expected)
        if reply == 'invalid':
            return
        assert proc.stdout.readline().strip() == 'done'
        total = time.monotonic()-t
        data = json.loads((root/'result.json').read_text())
        print(reply, data['status'], 'pose', round(pose, 4), 'total', round(total, 4), flush=True)
        if options and options.get("pose_only"):
            assert not any((root/f).exists() for f in files[1:])
        if compare:
            for f in files[:1] if options and options.get('pose_only') else files:
                if (baseline/f).read_bytes() != (root/f).read_bytes():
                    if f == 'result.json':
                        original=json.loads((baseline/f).read_text())
                        print([k for k in original if original[k]!=data[k]],flush=True)
                    raise AssertionError(f)
        return data

    try:
        run('pose miss')
        run('pose hit')
        run('pose hit', {'pose_only':True})
        run('invalid', {'voxel_size_m':-1})
        run('pose hit', {'voxel_size_m':.07, 'structure_weights':{'exterior_wall':.3}}, False)
        run('pose hit')
        with (root/'reference_pcd').open('ab') as f:
            f.write(b'\n')
        run('pose miss')
        print('PASS')
    finally:
        proc.stdin.close()
        proc.wait(timeout=10)
