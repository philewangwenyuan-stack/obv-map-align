"""Offline APISIX reconciliation with the actual service manifests."""
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "gateway/apisix"))
import sync


class Routes(unittest.TestCase):
    def run_sync(self, only, jwt):
        calls = []

        def request(method, path, body=None):
            calls.append((method, path, body))
            return {"list": [{"key": "/routes/obv-map-align"}] if path == "routes" else []}

        with patch.object(sync, "JWT_ONLY", only), patch.dict(os.environ, OBV_DIGITAL_JWT=jwt),                 patch.object(sync, "load_clients", return_value={"test": []}),                 patch.object(sync, "request", request):
            sync.reconcile()
        return calls

    def test_server(self):
        calls = self.run_sync(True, "1")
        routes = {p: b for m, p, b in calls if m == "PUT" and p.startswith("routes/")}
        self.assertIn("/docs", routes["routes/obv-api-docs-shell"]["uris"])
        docs = routes["routes/obv-api-docs-jwt"]
        self.assertIn("/openapi.json", docs["uris"])
        self.assertIn("/api/map-align/openapi.json", docs["uris"])
        self.assertEqual(docs["plugins"]["proxy-rewrite"]["headers"]["set"]["X-Docs-Auth"], "jwt")
        self.assertIn("routes/obv-obv-pcd_jobs-jwt", routes)
        for path, body in routes.items():
            if not path.endswith(("-health", "-shell")):
                self.assertTrue(path.endswith("-jwt"))
                self.assertNotIn("vars", body)
                self.assertNotIn("key-auth", body["plugins"])
                self.assertIn("obv_jwt", str(body["plugins"]))
        self.assertIn(("DELETE", "routes/obv-map-align", None), calls)
        self.assertIn("/api/point-cloud-registration/v1/jobs/:id/files/:name",
                      routes["routes/obv-point-cloud-registration_jobs-jwt"]["uris"])

    def test_no_fallback(self):
        with self.assertRaises(ValueError):
            self.run_sync(True, "0")

    def test_duplicate_route_ids(self):
        service = {"name": "demo", "health": "/health", "digital_jwt": True,
                   "routes": [{"id": "same", "paths": [path], "methods": ["GET"]}
                              for path in ("/one", "/two")]}
        with patch.object(sync, "JWT_ONLY", True), patch.dict(os.environ, OBV_DIGITAL_JWT="1"):
            with self.assertRaisesRegex(ValueError, "duplicate"):
                sync.validate_routes(service, set())

    def test_development(self):
        self.assertTrue(any(p == "routes/obv-map-align" and m == "PUT"
                            for m, p, _ in self.run_sync(False, "0")))


if __name__ == "__main__":
    unittest.main()
