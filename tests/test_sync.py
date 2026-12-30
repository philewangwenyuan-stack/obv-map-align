"""Offline APISIX reconciliation with the actual service manifests."""
import os
import json
import re
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "gateway/apisix"))
import sync


class Routes(unittest.TestCase):
    def test_tasks_bridge_keeps_jwt_and_paths(self):
        env = dict(OBV_DIGITAL_JWT="1", HDM_TASKS="1", HDM_CENTER="1", HDM_DEVIATION="1")
        calls = {}
        with patch.dict(os.environ, env), patch.object(sync, "JWT_ONLY", False), \
                patch.object(sync, "request", lambda m, p, body: calls.update({p: body})):
            sync.configure_tasks()
            original = {k: v for k, v in calls.items() if k.startswith("routes/")}
            self.assertEqual(len(original), 2)
            self.assertIn("hdm-tasks-entry:8080", calls["upstreams/hdm-tasks"]["nodes"])
            calls.clear()
            sync.configure_tasks(bridge=True)
            self.assertIn("hdm-bridge-entry:8080", calls.pop("upstreams/hdm-tasks")["nodes"])
            self.assertEqual(calls, original)
            for route in calls.values():
                self.assertIn("obv_jwt", str(route["plugins"]))
                self.assertTrue(all(uri.startswith("/api/v2/") for uri in route["uris"]))

    def test_deviation_scope(self):
        calls = {}
        env = {"OBV_DIGITAL_JWT": "1", "HDM_CENTER": "1", "HDM_DEVIATION": "1"}
        with patch.dict(os.environ, env), patch.object(sync, "JWT_ONLY", False), \
                patch.object(sync, "request", lambda m, p, body: calls.update({p: body})):
            sync.configure_deviation()
        dispatch = calls["routes/hdm-deviation-dispatch-jwt"]
        self.assertEqual(dispatch["vars"], [["http_x_hdm_algorithm", "==", "point-cloud-deviation"]])
        pattern = calls["routes/hdm-deviation-status-jwt"]["vars"][0][2]
        self.assertRegex("/api/v1/tasks/dev-" + "a"*36 + "/results", pattern)
        self.assertNotRegex("/api/v1/tasks/" + "a"*36, pattern)
        for path, route in calls.items():
            if path.startswith("routes/") and not path.endswith("-health"):
                self.assertTrue(path.endswith("-jwt"))
                self.assertIn("obv_jwt", str(route["plugins"]))

    def test_file_center_contract(self):
        calls = {}
        env = {"OBV_DIGITAL_JWT": "1", "HDM_CENTER": "1"}
        with patch.dict(os.environ, env), patch.object(sync, "JWT_ONLY", False), \
                patch.object(sync, "request", lambda m, p, body: calls.update({p: body})):
            sync.configure_center()
        spec = json.loads((sync.ROOT.parents[1] / "services/platform/unified-api/src/center.json")
                          .read_text(encoding="utf-8"))
        expected = {(path, method) for path, item in spec["paths"].items() for method in item}
        expected.add(("/api/v1/projects/openapi.json", "get"))
        actual = set()
        for name, route in calls.items():
            if name.startswith("routes/"):
                self.assertTrue(name.endswith("-jwt"))
                self.assertIn("obv_jwt", str(route["plugins"]))
                self.assertNotIn("key-auth", route["plugins"])
                self.assertEqual(route["upstream_id"], "hdm-center-api")
                for path in route["uris"]:
                    actual.add((re.sub(r":(\w+)", r"{\1}", path), route["methods"][0].lower()))
        self.assertEqual(expected, actual)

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
