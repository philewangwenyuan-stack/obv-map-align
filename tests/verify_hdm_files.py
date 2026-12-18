"""Run in the platform API network with the service token mounted read-only."""
import hashlib
import http.client
import json
import os
from pathlib import Path

token = Path("/run/secrets/hdm-token").read_text().strip()
owner = "verification-" + os.urandom(12).hex()
base = "/v1/files"


def check(method, path, status, body=None, user=owner, auth=True):
    conn = http.client.HTTPConnection("hdm-files", 8080, timeout=105)
    headers = {"X-HDM-Owner": user}
    if auth:
        headers["Authorization"] = "Bearer " + token
    conn.request(method, path, body, headers)
    response = conn.getresponse()
    data = response.read()
    conn.close()
    print(method, response.status, flush=True)
    if response.status != status:
        raise RuntimeError(f"expected {status}, got {response.status}")
    return data


check("GET", "/health", 200)
check("POST", base, 401, b"x", auth=False)
check("POST", base, 400, b"")
check("POST", base, 413, b"x" * ((8 << 20) + 1))
payload = os.urandom(65537)
item = json.loads(check("POST", base, 201, payload))
path = base + "/" + item["id"]
try:
    assert item["size"] == len(payload)
    assert item["sha256"] == hashlib.sha256(payload).hexdigest()
    check("GET", path, 404, user=owner + "-other")
    check("DELETE", path, 404, user=owner + "-other")
    assert check("GET", path, 200) == payload
finally:
    check("DELETE", path, 204)
check("GET", path, 404)
print("PASS: file round trip, digest, isolation and cleanup")
