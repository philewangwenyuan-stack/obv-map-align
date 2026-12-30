"""Use two separate JWT test users and the actual HTTPS file center."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import time
from urllib.parse import urlsplit

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / "deploy"))
sys.path.insert(0, str(root / "services/algorithms/point-cloud-deviation/tests"))
from hdm_files import Client
from fixture import ref, scan, options, verify, pcd

origin = os.environ["REG_HOST"]
url = urlsplit(origin)
token = os.environ["OBV_ACCESS_TOKEN"]
other = os.environ["OTHER_USER"]
center = Client(origin, token)
algorithm = "point-cloud-deviation"
base = "/api/v1/algorithms/" + algorithm


def call(path, body=None, expected=200, auth=token, method=None):
    headers = {"Content-Type": "application/json"}
    if auth:
        headers["Authorization"] = "Bearer " + auth
    if path == "/api/v1/tasks" and body:
        headers["X-HDM-Algorithm"] = algorithm
    c = http.client.HTTPSConnection(url.hostname, url.port, timeout=80)
    try:
        c.request(method or ("POST" if body is not None else "GET"), path,
                  json.dumps(body).encode() if body is not None else None, headers)
        r = c.getresponse()
        data = r.read()
        assert r.status == expected, (path, r.status, data[:180])
        if expected < 300:
            obj = json.loads(data)
            return obj.get("data", obj)
    finally:
        c.close()


call(base, auth=None, expected=401)
assert call(base)["code"] == algorithm
assert base + "/tasks" in call(base + "/openapi.json")["paths"]
project = center.request("POST", "/projects", {"name": "Synthetic deviation check"})["id"]
directory = f"/projects/{project}/files"
print("test project", project)
try:
    with tempfile.TemporaryDirectory() as td:
        def upload(name, points):
            path = Path(td) / name
            path.write_bytes(pcd(points))
            return str(center.upload(project, path))
        data = dict(algorithm=algorithm, project_id=project, aligned_in_metres=True,
                    reference_file_id=upload("ref.pcd", ref),
                    aligned_file_id=upload("scan.pcd", scan), parameters=options)
    call(base + "/tasks", data, 404, other)
    call(base + "/tasks", dict(data, aligned_in_metres=False), 400)
    call(base + "/tasks", dict(data, parameters=dict(min_mm=501, max_mm=50)), 400)
    broken = dict(data, parameters=dict(options, footprint_m=[[0,0],[2,2],[2,0],[0,2]]))
    bad = call("/api/point-cloud-deviation/v1/analyze", broken, 202)["poll"]
    for _ in range(40):
        time.sleep(1)
        if call(bad)["status"] == "FAILED":
            break
    assert call(bad)["error"]["status"] == 422
    call(bad, method="DELETE")
    call(bad, expected=404)
    print("invalid footprint and delete PASS")
    poll = call("/api/v1/tasks", data, 202)["poll"]
    print("poll", poll)
    call(poll, expected=404, auth=other)
    for _ in range(180):
        time.sleep(1)
        job = call(poll)
        if job["status"] in ("SUCCEEDED", "FAILED", "CANCELLED"):
            break
    assert job["status"] == "SUCCEEDED", job
    result = call(poll + "/results")
    verify(result)
    assert result == job["results"]
    print("counts", {k:result[k] for k in ("valid","inside","boundary","outside","selected","noise","cluster_count")})
    expected = {"heatmap":372, "interior":372, "outside":2, "boundary":1, "selected":10,
                "noise":1, "cluster_1":5, "cluster_2":4}
    for name, n in expected.items():
        uid = result["files"][name + ".pcd"]
        content = center.request("GET", "/files/" + uid + "/content", binary=True)
        metadata = center.request("GET", "/files/" + uid)
        assert metadata["project"] == project and metadata["state"] == "ready"
        assert hashlib.sha256(content).hexdigest() == metadata["sha256"]
        head, raw = content.split(b"DATA binary\n")
        assert f"POINTS {n}\n".encode() in head and len(raw) == n * (24 if name=="heatmap" else 16)
        assert struct.unpack_from("<f", raw, 12)[0] == 9
        if name == "heatmap":
            assert b"deviation_mm rgb" in head
            assert abs(struct.unpack_from("<f",raw,361*24+16)[0]-100)<.01
        call("/api/v1/files/" + uid, expected=404, auth=other)
    report = center.request("GET","/files/"+result["report_file_id"]+"/content",binary=True)
    assert json.loads(report)["files"] == result["files"]
    print("PASS 8 binary PCDs and report, file IDs, checksums, isolation")
    cancel = call(base + "/tasks", data, 202)["poll"]
    call(cancel + "/cancel", {}, 404, other)
    call(cancel + "/cancel", {})
    for _ in range(30):
        time.sleep(1)
        if call(cancel)["status"] == "CANCELLED":
            break
    assert call(cancel)["status"] == "CANCELLED"
    retry = call(cancel + "/retry", {}, 202)
    assert retry["retry_of"] == cancel.split("/")[-1]
    call(retry["poll"] + "/cancel", {})
    for _ in range(40):
        time.sleep(1)
        if call(retry["poll"])["status"] == "CANCELLED":
            break
    assert call(retry["poll"])["status"] == "CANCELLED"
    call(poll, method="DELETE")
    assert center.request("GET", "/files/"+result["report_file_id"])["state"] == "ready"
    print("cancel, retry and durable report PASS")
finally:
    from project_cleanup import cleanup
    cleanup(center.request, "/projects/" + project)
