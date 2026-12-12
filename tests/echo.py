"""Loopback integration fixture only. Never publish this container."""
import base64
import hashlib
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        if self.headers.get("Upgrade", "").lower() == "websocket":
            key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
            self.end_headers()
            self.close_connection = True
            if self.rfile.read(2) == b"\x81\x82":
                mask = self.rfile.read(4)
                data = self.rfile.read(2)
                self.wfile.write(b"\x81\x02" + bytes(x ^ y for x, y in zip(mask, data)))
            return
        leaky = any(k in self.headers for k in ("Authorization", "X-API-Key"))
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        data = json.dumps([self.command, self.path, leaky, body.decode()]).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_POST = do_PUT = do_DELETE = do_GET


ThreadingHTTPServer(("", 8080), Handler).serve_forever()
