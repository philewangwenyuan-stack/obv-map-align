"""Real HTTPS file and task regression. Uses a new synthetic project only."""
from pathlib import Path
import csv
import hashlib
import json
import struct
import tempfile
import time
from uuid import uuid4
from task_client import api, c, other
from project_cleanup import cleanup


def create_cloud(path):
    with path.open("wb") as f:
        f.write(b"VERSION .7\nFIELDS x y z\nSIZE 4 4 4\nTYPE F F F\nCOUNT 1 1 1\n"
                b"WIDTH 10000000\nHEIGHT 1\nPOINTS 10000000\nDATA binary\n")
        for y in range(-500, 500):
            f.write(b"".join(struct.pack("<fff", x/8, y/8, z/8)
                             for x in range(-500, 500) for z in range(10)))


def task(payload):
    start = time.monotonic()
    key = uuid4().hex
    row = api("/tasks", payload, 202, key=key)
    assert api("/tasks", payload, 202, key=key)["task_id"] == row["task_id"]
    path = "/tasks/" + row["task_id"]
    api(path, auth=other, expected=404)
    previous = None
    while time.monotonic()-start < 1200:
        state = api(path)
        if previous != state["stage"]:
            previous = state["stage"]
            print(previous, round(time.monotonic()-start, 1), flush=True)
        if state["status"] == "SUCCEEDED":
            break
        assert state["status"] in ("QUEUED", "RUNNING"), state
        time.sleep(2)
    else:
        raise TimeoutError(path)
    out = api(path + "/results")
    report = c.request("GET", "/files/"+out["report_file_id"]+"/content", binary=True)
    assert hashlib.sha256(report).hexdigest() == out["sha256"]["report.json"]
    assert json.loads(report)["files"] == out["files"]
    assert out["input_points"] == 10_000_000
    for name in ("tiles.csv", "cloud.pcd"):
        content = c.request("GET", "/files/"+out["files"][name]+"/content", binary=True)
        assert hashlib.sha256(content).hexdigest() == out["sha256"][name]
        if name == "tiles.csv":
            entries = list(csv.DictReader(content.decode().splitlines()))
            assert len(entries) == out["tiles"]
            count = 0
            for t in entries:
                assert int(t["first_point"]) == count and int(t["level"]) == out["lod"]
                count += int(t["count"])
            assert count == out["output_points"]
    points = content.split(b"DATA binary\n", 1)[1]
    assert len(points) == 12*out["output_points"]
    print("PASS", out["cache"], out["lod"], out["output_points"], out["tiles"], flush=True)
    return out, points


def run():
    assert "spatial" in api("/openapi.json")["paths"]["/api/v2/tasks"]["post"]["requestBody"]["content"]["application/json"]["examples"]
    project = c.request("POST", "/projects", {"name": "HDM spatial synthetic"})["id"]
    print("temporary project", project, flush=True)
    try:
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/"grid.pcd"
            create_cloud(path)
            f = str(c.upload(project, path))
        spec = dict(project_id=project, algorithm="point-cloud-spatial", inputs={"cloud":f})
        api("/tasks", spec, 404, other, uuid4().hex)
        for invalid in (dict(lod=4), dict(roi=[0]*6), dict(tile_m=7)):
            api("/tasks", dict(spec, parameters=invalid), 400, key=uuid4().hex)
        out, _ = task(dict(spec, parameters={"lod":1}))
        assert out["cache"] == "miss" and out["output_points"] == 1_250_000
        version = api("/datasets", dict(project_id=project, name="grid", kind="point-cloud",
                                         frame="local", unit="m", file_id=f))
        spec.pop("inputs")
        spec["dataset_versions"] = {"cloud":version["version_id"]}
        out, data = task(dict(spec, parameters={"roi":[-1,-1,0,1,1,1]}))
        assert out["cache"] == "hit" and out["tiles"] == 4
        assert out["output_points"] == 2048
        assert set(struct.iter_unpack("<fff", data)) == {
            (x/8,y/8,z/8) for x in range(-8,8) for y in range(-8,8) for z in range(8)}
        out, _ = task(dict(spec, parameters={"lod":3}))
        assert out["cache"] == "hit" and out["output_points"] == 126*126*2
        print("PASS 10M, ROI, LOD, cache, dataset, ACL, SHA-256", flush=True)
    finally:
        cleanup(c.request, "/projects/" + project)


if __name__ == "__main__":
    run()
