import os, json, uuid, urllib.request
base = os.environ["REG_HOST"].rstrip("/")
headers = {"Authorization": "Bearer " + os.environ["OBV_ACCESS_TOKEN"]}
def upload(path, files, data):
    boundary = uuid.uuid4().hex
    body = bytearray()
    for name, value in {**files, **data}.items():
        filename, raw = value if isinstance(value, tuple) else ("", value.encode())
        suffix = f'; filename="{filename}"' if filename else ""
        body.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"{suffix}\r\n\r\n'.encode())
        body.extend(raw+b"\r\n")
    body.extend(f"--{boundary}--\r\n".encode())
    headers["Content-Type"] = "multipart/form-data; boundary="+boundary
    req = urllib.request.Request(base+path,bytes(body),headers)
    with urllib.request.urlopen(req, timeout=150) as r:
        return r.read()
