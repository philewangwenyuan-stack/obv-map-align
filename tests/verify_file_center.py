"""Live integration test. Requires two distinct JWT identities, no signing keys."""
from project_cleanup import cleanup
import hashlib
import http.client
import json
import os
import time
from urllib.parse import urlsplit


def run(connect, owner, guest, subject, restart=lambda: None):
    def call(method, path, data=None, auth=owner, expected=200, digest=None):
        headers = {"X-HDM-Owner": "ignored", "X-Consumer-Username": "jwt:ignored"}
        if auth:
            headers["Authorization"] = "Bearer " + auth
        if isinstance(data, dict):
            data = json.dumps(data).encode()
            headers["Content-Type"] = "application/json"
        elif data is not None:
            headers["Content-Type"] = "application/octet-stream"
            headers["X-Part-SHA256"] = digest or hashlib.sha256(data).hexdigest()
        c = connect()
        try:
            c.request(method, "/api/v1" + path, data, headers)
            r = c.getresponse()
            body = r.read()
            if r.status != expected:
                raise RuntimeError(f"{method} {path}: expected {expected}, got {r.status}")
            if expected != 200:
                return
            if r.getheader("Content-Type", "").startswith("application/octet-stream"):
                return body
            obj = json.loads(body)
            return obj["data"] if "data" in obj else obj
        finally:
            c.close()

    def wait(path, state):
        for _ in range(120):
            time.sleep(1)
            value = call("GET", path)["state"]
            if value == state:
                return
            if value in ("failed", "ready"):
                raise RuntimeError(value)
        raise TimeoutError(state)

    call("GET", "/projects", auth=None, expected=401)
    api = call("GET", "/projects/openapi.json")
    assert sum(len(v) for v in api["paths"].values()) == 17
    project = "/projects/" + call("POST", "/projects", {"name": "HDM synthetic verification"})["id"]
    print("created", project, flush=True)
    member = project + "/members/" + subject
    directory = project + "/files"
    try:
        call("GET", directory, auth=guest, expected=404)
        call("PUT", member, {"role": "viewer"})
        call("GET", directory, auth=guest)
        call("GET", project + "/members", auth=guest, expected=403)
        chunks = [os.urandom(8 << 20) for _ in range(4)] + [os.urandom(1025)]
        full = b"".join(chunks)
        meta = {"name": "合成点云.bin", "size": len(full), "sha256": hashlib.sha256(full).hexdigest()}
        call("POST", directory, meta, auth=guest, expected=403)
        call("PUT", member, {"role": "editor"})
        result = call("POST", directory, meta, auth=guest)
        assert result["part_size"] == 8 << 20 and result["part_count"] == 5
        f = "/files/" + result["id"]
        parts = f + "/parts/"
        call("GET", f + "/content", expected=409)
        call("PUT", parts + "5", chunks[-1], guest, 422, "0" * 64)
        call("PUT", parts + "5", chunks[-1], guest)
        call("PUT", parts + "1", chunks[0], guest)
        call("POST", f + "/complete", auth=guest, expected=409)
        call("PUT", parts + "5", os.urandom(1025), guest, 409)
        assert call("PUT", parts + "5", chunks[-1], guest)["replayed"]
        print("permissions, out-of-order, hash, conflict, replay PASS", flush=True)
        restart()
        uploaded = call("GET", f, auth=guest)["uploaded"]
        assert uploaded == [1, 5]
        call("DELETE", member)
        call("GET", f, auth=guest, expected=404)
        call("PUT", parts + "2", chunks[1], guest, 404)
        call("PUT", member, {"role": "editor"})
        for number, chunk in enumerate(chunks, 1):
            if number not in uploaded:
                call("PUT", parts + str(number), chunk, guest)
        call("POST", f + "/complete", auth=guest)
        wait(f, "ready")
        call("PUT", member, {"role": "viewer"})
        call("DELETE", f, auth=guest, expected=403)
        assert call("GET", parts + "5", auth=guest) == chunks[4]
        assert call("GET", f + "/content", auth=guest) == full
        assert call("DELETE", f)["state"] == "trashed"
        snapshot = call("GET", f)
        assert snapshot["purge_at"] and not any(snapshot["references"].values())
        call("GET", f + "/content", expected=409)
        call("POST", f + "/restore", auth=guest, expected=403)
        stale = dict(snapshot["references"], versions=1)
        call("POST", f + "/purge", dict(sha256=snapshot["sha256"], references=stale), expected=409)
        assert call("POST", f + "/restore")["state"] == "ready"
        assert call("GET", f + "/content") == full
        print("trash, stale confirmation and restore PASS", flush=True)
        print("resume, revoke, complete, stream PASS bytes", len(full), flush=True)
        bad = call("POST", directory, {"name": "wrong.bin", "size": 3, "sha256": "0" * 64})
        bad = "/files/" + bad["id"]
        call("PUT", bad + "/parts/1", b"abc")
        call("POST", bad + "/complete")
        wait(bad, "failed")
        call("GET", bad + "/content", expected=409)
        print("whole-file mismatch rejected PASS", flush=True)
    finally:
        cleanup(call, project)
        call("GET", directory, expected=404)


if __name__ == "__main__":
    url = urlsplit(os.environ["REG_HOST"])
    if url.scheme != "https":
        raise ValueError("HTTPS required")
    run(lambda: http.client.HTTPSConnection(url.hostname, url.port, timeout=120),
        os.environ["OBV_ACCESS_TOKEN"], os.environ["OTHER_USER"], os.environ["OTHER_SUBJECT"])

