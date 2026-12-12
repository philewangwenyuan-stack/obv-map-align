"""Run against an idle test stack with cpu_threads=8, PCD_THREADS=8."""
import json
import os
from pathlib import Path
import sys
import time
from urllib.request import urlopen, Request

host = os.environ.get("REG_HOST", "http://127.0.0.1:18765")
headers = {"Authorization": "Bearer " + os.environ["OBV_ACCESS_TOKEN"]}


def submit(route, data, mime):
    request = Request(host + "/api/" + route, data=data, headers={
        **headers, "Content-Type": mime, "Prefer": "respond-async"})
    with urlopen(request, timeout=30) as r:
        assert r.status == 202
        return json.load(r)["poll"]


def read(path):
    with urlopen(Request(host + path, headers=headers), timeout=10) as r:
        return json.load(r)


body = b"".join(
    b'--pair\r\nContent-Disposition: form-data; name="' + name
    + b'"; filename="cloud.pcd"\r\n\r\n' + Path(path).read_bytes() + b'\r\n'
    for name, path in zip([b"reference_pcd", b"moving_pcd"], sys.argv[1:3]))
zip_data = Path(sys.argv[3]).read_bytes()
pcd = submit("point-cloud-registration/v1/align", body + b"--pair--\r\n",
             "multipart/form-data; boundary=pair")
for _ in range(20):
    time.sleep(.27)
    first = read(pcd)
    if first["stage"] != "queued":
        break
assert first["status"] == "running" and first["stage"] != "queued", first
bim = submit("obv-pcd/v1/convert", zip_data, "application/zip")
time.sleep(.45)
pending = read(bim)
assert pending["stage"] == "queued" and pending["queue_position"] >= 1, pending
print("BIM queued behind registration", pending["queue_position"])
for _ in range(40):
    state = read(pcd)
    print(state["stage"], state["progress"])
    if state["status"] != "running":
        break
    time.sleep(.30)
assert state["status"] == "needs_review" and state["progress"] == 100
for _ in range(12):
    time.sleep(1.1)
    state = read(bim)
    if state["status"] == "completed":
        break
assert state["status"] == "completed" and state["progress"] == 100
print("PASS")
