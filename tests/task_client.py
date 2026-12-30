"""HTTPS acceptance. Requires REG_HOST and two independent temporary JWTs."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import sys
import tempfile
import time
from uuid import uuid4

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / "deploy"))
sys.path.insert(0, str(root / "services/algorithms/point-cloud-deviation/tests"))
from hdm_files import Client

token = os.environ["OBV_ACCESS_TOKEN"]
other = os.environ["OTHER_USER"]
c = Client(os.environ["REG_HOST"], token)


def api(path, body=None, expected=200, auth=token, key=None):
    h = {"Content-Type": "application/json"}
    if auth:
        h["Authorization"] = "Bearer " + auth
    if key:
        h["Idempotency-Key"] = key
    conn = http.client.HTTPSConnection(c.host, c.port, timeout=60)
    try:
        conn.request("POST" if body is not None else "GET", "/api/v2"+path,
                     json.dumps(body).encode() if body is not None else None, h)
        r = conn.getresponse()
        b = r.read()
        assert r.status == expected, (path, r.status, b[:120])
        if r.status < 300:
            v = json.loads(b)
            return v.get("data", v)
    finally:
        conn.close()


def upload(project, name, data):
    with tempfile.TemporaryDirectory() as temp:
        f = Path(temp) / name
        f.write_bytes(data if isinstance(data, bytes) else json.dumps(data).encode())
        return str(c.upload(project, f))


def wait(path, expected="SUCCEEDED"):
    for _ in range(180):
        time.sleep(1)
        v = api(path)
        if v["status"] not in ("QUEUED", "RUNNING"):
            assert v["status"] == expected, v
            return v
    raise TimeoutError(path)


def execute(project, algorithm, inputs, **kwargs):
    spec = dict(project_id=project, algorithm=algorithm, inputs=inputs, **kwargs)
    key = uuid4().hex
    row = api("/tasks", spec, 202, key=key)
    path = "/tasks/"+row["task_id"]
    assert row["poll"] == "/api/v2"+path
    assert api("/tasks", spec, 202, key=key)["task_id"] == row["task_id"]
    api("/tasks", dict(spec, priority=4), 409, key=key)
    api(path, auth=other, expected=404)
    job = wait(path)
    result = api(path+"/results")
    for name, file in dict(result["files"], **{"report.json": result["report_file_id"]}).items():
        b = c.request("GET", "/files/"+file+"/content", binary=True)
        assert hashlib.sha256(b).hexdigest() == result["sha256"][name]
        if name.endswith(".pcd"):
            assert b"DATA " in b[:512]
        else:
            report = json.loads(b)
    print("PASS", algorithm, job["attempt"], job["quality_status"], list(result["files"]), flush=True)
    return report, result
