import json, math, random, struct, os, hashlib, time

def pcd(points):
    header = "VERSION 0.7\nFIELDS x y z intensity\nSIZE 4 4 4 4\nTYPE F F F F\nCOUNT 1 1 1 1\nWIDTH %d\nHEIGHT 1\nPOINTS %d\nDATA ascii\n" % (len(points), len(points))
    return (header + "".join(f"{x} {y} {z} 9\n" for x,y,z in points)).encode()


ref = [(x/10, y/10, 1) for x in range(1, 20) for y in range(1,20)]
scan = ref + [(0.5+i*.01, .5,1.1) for i in range(5)] + [(1.5,1.5+i*.01,1.2) for i in range(4)] + [(1,1,1.125),(.01,.4,1),(-1,1,1),(1,1,4),(1,1,1.7)]
options = dict(min_mm=80, max_mm=250, radius_m=.011, min_points=3, max_clusters=4,
               heat_max_mm=300, footprint_m=[[0,0],[2,0],[2,2],[0,2]], z_range_m=[0,3], buffer_m=.05)


def verify(report):
    assert [report[k] for k in ("valid","inside","boundary","outside","selected","noise","cluster_count")] == [375,372,1,2,10,1,2], report
    assert [c["points"] for c in report["clusters"]] == [5,4]

