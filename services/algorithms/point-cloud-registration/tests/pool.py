"""Isolated concurrency checks through the real API, using the F3 pair."""
import concurrent.futures
import json
import os
from pathlib import Path
import sys
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen
import uuid

host = os.environ.get("REG_HOST", "http://127.0.0.1:18765")
prefix = "/api/point-cloud-registration"
headers = {"Authorization": "Bearer " + os.environ["OBV_ACCESS_TOKEN"]}
boundary = uuid.uuid4().hex
data = bytearray()
for key, filename in zip(("reference_pcd", "moving_pcd"), sys.argv[1:3]):
    data.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"; filename="input.pcd"\r\n\r\n'.encode())
    data.extend(Path(filename).read_bytes())
    data.extend(b"\r\n")
data.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="options"\r\n\r\n{{"async":true}}\r\n--{boundary}--\r\n'.encode())


def get(path):
    with urlopen(Request(host + path, headers=headers), timeout=10) as r:
        return json.load(r)


def submit(_):
    req = Request(host + prefix + "/v1/align", data=data,
                  headers=dict(headers, **{"Content-Type": "multipart/form-data; boundary=" + boundary}))
    with urlopen(req, timeout=90) as r:
        assert r.status == 202
        return json.load(r)["poll"]


health = get(prefix+"/health")
n = int(os.environ["PCD_WORKERS"])
assert n == health["workers"] == health["available"]
print("pool", health, flush=True)
with concurrent.futures.ThreadPoolExecutor(n) as pool:
    urls = list(pool.map(submit, range(n)))
assert len(set(urls)) == n
assert get(prefix+"/health")["available"] == 0
try:
    submit(None)
    raise AssertionError("excess submission was accepted")
except HTTPError as e:
    assert e.code == 429
    print("overload 429", flush=True)

for _ in range(180):
    if get(prefix+"/health")["available"] == n:
        break
    time.sleep(1)
else:
    raise AssertionError("workers not released")
for url in urls:
    state = get(url)
    assert state["status"] == "needs_review" and len(state["files"]) == 3
    time.sleep(.28)
for url in urls:
    path = get(url)["files"]["aligned.pcd"]
    time.sleep(.27)
    with urlopen(Request(host+path, headers=headers), timeout=30) as r:
        assert len(r.read().split(b"DATA binary\n",1)[1]) == 142653*16
    time.sleep(.27)
print("PASS", n, "concurrent results and downloads")
