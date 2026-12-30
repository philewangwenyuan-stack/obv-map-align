"""Deterministic two-patch acceptance and degeneracy cases."""
from fixture import pcd
import math
import struct
import json
import tempfile
from pathlib import Path
import subprocess
import sys

faces = [
    dict(component_id="W-01", kind="wall", center_m=[0,0,1], normal=[1,0,0],
         axis_u=[0,1,0], size_m=[2,2]),
    dict(component_id="F-02", kind="floor", center_m=[4,0,0], normal=[0,0,1],
         axis_u=[1,0,0], size_m=[2,2])]
reference, aligned = [], []
for i in range(10):
    for j in range(10):
        x, y = (i-4.5)*.1, (j-4.5)*.1
        reference.extend([(0,x,y+1), (x+4,y,0)])
        aligned.extend([(.04 if i<2 and j<2 else .004*y,x,y+1),
                        (x+4,y,.25 if i<2 and j<2 else -.03 if i>7 and j>7 else 0)])
aligned.append((20,0,0))
parameters = dict(min_mm=10,max_mm=500,radius_m=.15,min_points=3,
                  inspection=dict(cell_m=.1,support_m=.08,tolerance_mm=5,
                                  fit_band_mm=10,verticality_mm_per_m=3))


def verify(v):
    assert v["measured"] == 200 and v["unassociated"] == 1
    assert v["selected"] == 12 and v["cluster_count"] == 3
    assert v["statistics"]["pass_points"] == 188
    assert abs(v["statistics"]["point_pass_rate"]-.94)<1e-6
    assert abs(v["statistics"]["p99_abs_mm"]-250)<1e-4
    assert abs(v["statistics"]["p95_abs_mm"]-30)<1e-4
    wall = v["faces"][0]["plane"]
    assert abs(wall["verticality_mm_per_m"]-4)<.001 and not wall["verticality_pass"]
    assert wall["flatness_mm"]<.001 and wall["flatness_pass"]
    assert v["faces"][1]["plane"]["verticality_mm_per_m"] is None
    groups = {c["classification"]:c for c in v["clusters"]}
    for name, d in [("formwork_bulge",.04), ("obstacle",.25), ("recess",-.03)]:
        c = groups[name+"_candidate"]
        assert c["review_required"] and c["points"]==4
        assert abs(c["projected_area_m2"]-.04)<1e-6
        assert abs(c["signed_volume_m3"]-.04*d)<1e-7


if __name__=="__main__":
    with tempfile.TemporaryDirectory() as td:
        path = Path(td)
        a,b = path/"a",path/"b"
        a.write_bytes(pcd(reference))
        b.write_bytes(pcd(aligned))
        def run(items,sign=0):
            spec = f"10 500 .15 3 8 150 -100000 100000 0 0 V2 .08 1 .1 5 5 3 10 150 1 {sign} {len(items)}"
            for f in items:
                spec += " "+f["component_id"]+" "+f["kind"]+" "+" ".join(map(str,
                    f["center_m"]+f["normal"]+f["axis_u"]+f["size_m"]))
            return json.loads(subprocess.check_output([sys.argv[1],a,b,path],input=spec.encode()))
        v=run(faces)
        verify(v)
        assert abs(v["statistics"]["rmse_mm"]-math.sqrt(sum(
            ((p[0] if p[0]<1 else p[2])*1000)**2 for p in aligned[:-1])/200))<.001
        header,body=(path/"heatmap.pcd").read_bytes().split(b"DATA binary\n")
        assert b"deviation_mm rgb face_index" in header
        assert len(list(struct.iter_unpack("<fffffIf",body)))==200
        assert run(faces,-1)["selected"]==4
        assert run(faces,1)["selected"]==8
        assert run([faces[0],faces[0]])["statistics"] is None
        b.write_bytes(pcd([(.2,y,z) for x,y,z in reference[::2]]))
        assert run(faces)["clusters"][0]["classification"]=="unclassified"
        b.write_bytes(pcd([(x,y,.009 if j==45 else 0) for j,(x,y,z) in enumerate(reference[1::2])]))
        assert not run(faces)["faces"][1]["plane"]["flatness_pass"]
        b.write_bytes(pcd(reference[:4]))
        assert run(faces)["faces"][0]["plane"] is None
        print("PASS signed distance, BIM, ambiguity, statistics, area, volume, classes and planes")
