"""Isolated gateway smoke test. Start with a newly started registration worker."""
import json
import os
import sys
import time
import uuid
from pathlib import Path
from urllib.request import Request, urlopen

host = os.getenv("REG_HOST","http://127.0.0.1:18765")
headers = {"Authorization": "Bearer " + os.environ["OBV_ACCESS_TOKEN"]}
boundary = uuid.uuid4().hex
body = bytearray()
for key, source in zip(("reference_pcd","moving_pcd"), sys.argv[1:3]):
    body.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"; filename="input.pcd"\r\n\r\n'.encode())
    body.extend(Path(source).read_bytes())
    body.extend(b"\r\n")


def submit(options):
    extra = (f'--{boundary}\r\nContent-Disposition: form-data; name="options"\r\n\r\n'
             f'{json.dumps(options)}\r\n--{boundary}--\r\n')
    req = Request(host+"/api/point-cloud-registration/v1/align", bytes(body)+extra.encode(),
                  dict(headers, **{"Content-Type":"multipart/form-data; boundary="+boundary}))
    start = time.monotonic()
    with urlopen(req, timeout=180) as response:
        result = json.load(response)
    print(options, result.get("reference_cache"), result.get("pose_ms"), result.get("solver_ms"),
          "HTTP seconds", round(time.monotonic()-start, 3))
    return result


def download(path):
    with urlopen(Request(host+path,headers=headers),timeout=60) as response:
        return response.read()


first = submit({})
assert first["status"] == "needs_review" and first["aligned_pose"] is None
assert first["reference_cache"] == "miss" and first["files_status"] == "ready"
pose = submit({"pose_only":True})
assert pose["reference_cache"] == "hit" and pose["files_status"] == "none"
assert "files" not in pose
warm = submit({})
assert warm["reference_cache"] == "hit"
pending = submit({"defer_files":True})
assert pending["files_status"] == "pending" and "files" not in pending
for _ in range(20):
    time.sleep(.5)
    done = json.loads(download(pending["poll"]))
    if done["files_status"] == "ready":
        break
assert done["files_status"] == "ready"
for r in (pose,warm,pending,done):
    for key in ("status","candidate_pose","metrics","review_reasons"):
        assert r[key] == first[key], key
for name, path in first["files"].items():
    assert download(path) == download(done["files"][name])
print("PASS")
