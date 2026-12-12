"""Check the jobs fixture through a local APISIX test gateway."""
import http.client
import json
import os
import socket

auth = ("Authorization", "Bearer " + os.environ["OBV_ACCESS_TOKEN"]) if os.getenv("OBV_ACCESS_TOKEN") else ("X-API-Key", os.environ["OBV_API_KEY"])
base = "/api/jobs/v1/jobs"
port = int(os.getenv("OBV_PORT", "8765"))
for method, suffix, status in [
    ("GET", "?page=3", 200), ("POST", "", 200), ("GET", "/42", 200),
    ("PUT", "/42", 200), ("DELETE", "/42", 200), ("POST", "/42", 404),
    ("DELETE", "", 404), ("GET", "/42/private", 404)
]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    body = "test" if method in ("POST", "PUT") else ""
    conn.request(method, base + suffix, body, dict([auth]))
    response = conn.getresponse()
    data = response.read()
    assert response.status == status, (method, suffix, response.status)
    if status == 200:
        assert json.loads(data) == [method, "/v1/jobs" + suffix, False, body], data
    conn.close()
    print(method, suffix, status)

for allowed in (False, True):
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        headers = (auth[0] + ": " + auth[1] + "\r\n") if allowed else ""
        sock.sendall((f"GET {base}/42/events HTTP/1.1\r\nHost: localhost\r\n"
                      "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
                      "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n" + headers + "\r\n").encode())
        with sock.makefile("rb") as stream:
            status = stream.readline().split()[1]
            assert status == (b"101" if allowed else b"401"), status
            print("WebSocket", status.decode())
            if allowed:
                while stream.readline() not in (b"", b"\r\n"):
                    pass
                sock.sendall(b"\x81\x82abcd" + bytes([ord("o") ^ 97, ord("k") ^ 98]))
                assert stream.read(4) == b"\x81\x02ok"
                print("echo OK")
