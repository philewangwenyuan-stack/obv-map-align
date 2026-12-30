"""Resumable HTTPS client. Only a file UUID is needed to continue an upload."""
import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import time
from urllib.parse import urlsplit
from uuid import UUID


class Client:
    def __init__(self, origin, token):
        url = urlsplit(origin)
        if url.scheme != "https" or not url.hostname or url.username or url.path not in ("", "/"):
            raise ValueError("REG_HOST must be an HTTPS origin")
        self.host, self.port, self.token = url.hostname, url.port, token

    def request(self, method, path, body=None, binary=False):
        headers = {"Authorization": "Bearer " + self.token}
        if isinstance(body, dict):
            headers["Content-Type"] = "application/json"
            body = json.dumps(body).encode()
        elif body is not None:
            headers["Content-Type"] = "application/octet-stream"
            headers["X-Part-SHA256"] = hashlib.sha256(body).hexdigest()
        for attempt in range(5):
            conn = http.client.HTTPSConnection(self.host, self.port, timeout=120)
            try:
                conn.request(method, "/api/v1" + path, body, headers)
                res = conn.getresponse()
                data = res.read()
                if res.status == 200:
                    return data if binary else json.loads(data)["data"]
                if res.status not in (429, 502, 503, 504):
                    raise RuntimeError(f"{method} {path}: HTTP {res.status}")
                raise ConnectionError(f"HTTP {res.status}")
            except (OSError, http.client.HTTPException):
                # Never replay non-idempotent creates after an ambiguous failure.
                if attempt == 4 or method == "POST":
                    raise
                time.sleep(2 ** attempt)
            finally:
                conn.close()

    def upload(self, project, source, resume=None):
        size = source.stat().st_size
        if not 0 < size <= 64 << 30:
            raise ValueError("file must be 1 byte to 64 GiB")
        checksum = hashlib.sha256()
        with source.open("rb") as f:
            for block in iter(lambda: f.read(1 << 20), b""):
                checksum.update(block)
        meta = {"name": source.name, "size": size, "sha256": checksum.hexdigest()}
        if not resume:
            resume = UUID(self.request("POST", f"/projects/{project}/files", meta)["id"])
        print("file_id", resume, flush=True)
        path = f"/files/{resume}"
        status = self.request("GET", path)
        if status["project"] != str(project) or any(status[k] != v for k, v in meta.items()):
            raise ValueError("file or project differs from the upload session")
        if status["state"] == "uploading":
            done = set(status["uploaded"])
            with source.open("rb") as f:
                for n in range(1, status["part_count"] + 1):
                    if n in done:
                        continue
                    f.seek((n - 1) * status["part_size"])
                    self.request("PUT", f"{path}/parts/{n}", f.read(status["part_size"]))
                    print("part", n, "/", status["part_count"], flush=True)
            status = self.request("POST", path + "/complete")
        delay = 1
        while status["state"] == "verifying":
            time.sleep(delay)
            delay = min(delay + 1, 10)
            status = self.request("GET", path)
        if status["state"] != "ready":
            raise RuntimeError(status["state"])
        print("ready", meta["sha256"])
        return resume

    def download(self, file_id, dest):
        path = f"/files/{file_id}"
        status = self.request("GET", path)
        if status["state"] != "ready":
            raise RuntimeError(status["state"])
        checksum = hashlib.sha256()
        with dest.open("xb") as f:
            try:
                for n in range(1, status["part_count"] + 1):
                    data = self.request("GET", f"{path}/parts/{n}", binary=True)
                    checksum.update(data)
                    f.write(data)
                if f.tell() != status["size"] or checksum.hexdigest() != status["sha256"]:
                    raise RuntimeError("download checksum mismatch")
            except BaseException:
                f.close()
                dest.unlink()
                raise
        print("verified", checksum.hexdigest())


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)
    sub.add_parser("create").add_argument("name")
    up = sub.add_parser("upload")
    up.add_argument("project", type=UUID)
    up.add_argument("source", type=Path)
    up.add_argument("--resume", type=UUID)
    down = sub.add_parser("download")
    down.add_argument("file", type=UUID)
    down.add_argument("destination", type=Path)
    for action in ("status", "remove", "restore", "retire", "purge"):
        op = sub.add_parser(action)
        op.add_argument("file", type=UUID)
        if action in ("retire", "purge"):
            op.add_argument("--confirm", type=Path, required=True,
                            help="Reviewed JSON from status for this file")
    args = parser.parse_args()
    c = Client(os.environ["REG_HOST"], os.environ["OBV_ACCESS_TOKEN"])
    if args.cmd == "create":
        print(c.request("POST", "/projects", {"name": args.name})["id"])
    elif args.cmd == "upload":
        c.upload(args.project, args.source, args.resume)
    elif args.cmd == "download":
        c.download(args.file, args.destination)
    else:
        path = f"/files/{args.file}"
        if args.cmd in ("status", "remove"):
            result = c.request("GET" if args.cmd == "status" else "DELETE", path)
        elif args.cmd == "restore":
            result = c.request("POST", path + "/restore")
        else:
            snapshot = json.loads(args.confirm.read_text(encoding="utf-8-sig"))
            if snapshot.get("id") != str(args.file):
                parser.error("confirmation belongs to another file")
            body = {key: snapshot[key] for key in ("sha256", "references")}
            result = c.request("POST", path + "/" + args.cmd, body)
        print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
