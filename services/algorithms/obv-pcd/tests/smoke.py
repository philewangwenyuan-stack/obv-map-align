"""Run only against the isolated obv-pcd test deployment with bimstub.py."""
import json
import os
from pathlib import Path
import sys
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError

base = os.getenv("PCD_TEST_URL", "http://127.0.0.1:18765/api/obv-pcd")
jwt = os.getenv("OBV_ACCESS_TOKEN")
archive = Path(sys.argv[1]).read_bytes()
result = Path(sys.argv[2])


def post(body, expected=200, kind="application/json"):
    if isinstance(body, dict):
        body = json.dumps(body).encode()
    if jwt:
        time.sleep(1.05)
    headers = {"Content-Type": kind}
    if jwt:
        headers["Authorization"] = "Bearer " + jwt
    try:
        reply = urlopen(Request(base + "/v1/convert", body, headers), timeout=140)
    except HTTPError as error:
        reply = error
    with reply:
        data = reply.read()
        assert reply.status == expected, (reply.status, data[:120])
        if expected == 200:
            assert int(reply.headers["X-PCD-B3dm-Faces"]) == 5219
            assert int(reply.headers["X-PCD-I3dm-Faces"]) == 182
            assert int(reply.headers["X-PCD-Instances"]) == 13
            assert int(reply.headers["X-PCD-Points"]) == 1142626
            head, points = data.split(b"DATA binary\n", 1)
            assert b"POINTS 1142626\n" in head and len(points) == 12 * 1142626
        print(kind, reply.status, len(data))
        return data


assert json.load(urlopen(base + "/health", timeout=5))["status"] == "ok"
root = "urn:bimbox.object:translation_result_v2/test"
resource = {"type": "resource", "role": "graphics", "urn": "$file$/三维/manifest.json"}
viewing = {"urn": root, "status": "success", "children": [
    {"type": "folder", "children": [
        {"type": "geometry", "role": "3d", "children": [resource]}]}]}
request = {"access_token": "local-test-token", "viewing": viewing, "resolution_m": 0.05}
pcd = post(request)
result.write_bytes(pcd)
direct = {"access_token": "local-test-token", "manifest_urn": root + "/三维/manifest.json"}
assert post(direct) == pcd
assert post(archive, kind="application/zip") == pcd
form = (b'--sample\r\nContent-Disposition: form-data; name="file"; filename="model.zip"\r\n'
        b'Content-Type: application/zip\r\n\r\n' + archive +
        b'\r\n--sample\r\nContent-Disposition: form-data; name="resolution_m"\r\n\r\n0.05\r\n--sample--\r\n')
assert post(form, kind="multipart/form-data; boundary=sample") == pcd
post(dict(direct, resolution_m=0), 422)
post(dict(direct, access_token="bad"), 502)
post(b"invalid", 422, "application/zip")
post(dict(request, viewing=dict(viewing, status="pending")), 422)
print("PASS")
