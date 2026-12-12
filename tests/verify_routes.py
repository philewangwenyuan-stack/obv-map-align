"""Exercise all four upload paths with an existing v1 JSON request (stdlib only)."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import time
from urllib.request import Request, urlopen
import uuid


def multipart(request):
    boundary = uuid.uuid4().hex
    parts = []

    def add(name, data, filename=None):
        disposition = f'Content-Disposition: form-data; name="{name}"'
        if filename:
            if any(c in filename for c in '"\r\n'):
                raise ValueError("Invalid multipart filename")
            disposition += f'; filename="{filename}"'
        parts.append(f"--{boundary}\r\n{disposition}\r\n\r\n".encode() + data + b"\r\n")

    for key in ("reference", "moving"):
        upload = request[key]
        add(key + "_pgm", base64.b64decode(upload["pgm_base64"], validate=True), upload["pgm_name"])
        add(key + "_yaml", upload["yaml_text"].encode(), key + ".yaml")
    if "config_yaml" in request:
        add("config_yaml", request["config_yaml"].encode())
    poses = {k: v for k, v in request.items() if k.endswith("_in_obv")}
    add("options", json.dumps(poses).encode())
    parts.append(f"--{boundary}--\r\n".encode())
    return b"".join(parts), "multipart/form-data; boundary=" + boundary


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("request", type=Path)
    parser.add_argument("--url", default="http://127.0.0.1:8765")
    args = parser.parse_args()
    token = os.getenv("OBV_ACCESS_TOKEN")
    api_key = os.getenv("OBV_API_KEY")
    if bool(token) == bool(api_key):
        parser.error("Set exactly one of OBV_ACCESS_TOKEN and OBV_API_KEY")
    auth = {"Authorization": "Bearer " + token} if token else {"X-API-Key": api_key}
    data = args.request.read_bytes()
    binary = multipart(json.loads(data))
    baseline = None
    for version, (body, content_type) in [("v1", (data, "application/json")), ("v2", binary)]:
        for prefix in ("", "/api/map-align"):
            path = f"{prefix}/{version}/align"
            headers = {"Content-Type": content_type, **auth}
            start = time.monotonic()
            with urlopen(Request(args.url.rstrip("/") + path, body, headers), timeout=150) as response:
                result = json.load(response)
                cache = response.headers.get("X-OBV-Reference-Cache")
            png = base64.b64decode(result.pop("overlay_png_base64"), validate=True)
            if baseline is None:
                baseline = (result, png)
            if baseline != (result, png):
                raise RuntimeError(f"Different JSON or overlay at {path}")
            if result["status"] != "accepted" and result["aligned_image_center_in_obv"] is not None:
                raise RuntimeError("Unaccepted pose exposed as final")
            print(path, result["status"], cache, round(time.monotonic() - start, 3),
                  hashlib.sha256(png).hexdigest())


if __name__ == "__main__":
    main()
