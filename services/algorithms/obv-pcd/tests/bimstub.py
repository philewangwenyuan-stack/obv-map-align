"""Local fixture for a Z-up LOD ZIP. Requires no BIMBase credentials."""
from base64 import urlsafe_b64decode
from http.server import BaseHTTPRequestHandler, HTTPServer
from zipfile import ZipFile
import sys

archive = ZipFile(sys.argv[1])
prefix = "urn:bimbox.object:translation_result_v2/test/三维/"
expected = {"manifest.json", "tileset0.json", "tileset1.json",
            "Data/1/0.b3dm.gz", "Data/1/0.i3dm.gz"}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        route, _, query = self.path.partition("?")
        if (not route.startswith("/bimserver/viewing/v3/items/") or
                query != "objectKeyEncoding=base64" or "=" in route):
            return self.send_error(400)
        if self.headers.get("Authorization") != "Bearer local-test-token":
            return self.send_error(401)
        urn = urlsafe_b64decode(route.split("/")[-1] + "===").decode()
        if not urn.startswith(prefix) or urn[len(prefix):] not in expected:
            return self.send_error(404)
        name = urn[len(prefix):]
        data = archive.read(name)
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        print(name, flush=True)


HTTPServer(("", 9800), Handler).serve_forever()
