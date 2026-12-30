"""Check the protected, deployed OpenAPI catalogue against the APISIX manifests."""
import json
import os
import re
import sys
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / "gateway/apisix"))
import sync

base = os.environ.get("REG_HOST", "http://127.0.0.1:18765").rstrip("/")
jwt = os.environ.get("OBV_ACCESS_TOKEN")
headers = {"Authorization": "Bearer " + jwt} if jwt else {"X-API-Key": os.getenv("OBV_API_KEY","")}


def request(path, credentials=headers):
    with urlopen(Request(base + path, headers=credentials), timeout=15) as response:
        assert response.status == 200
        data = response.read()
        if path.endswith(".json"):
            assert "no-store" in response.headers.get("Cache-Control", "")
            return json.loads(data)
        return data


def protected(path):
    for h in ({}, {"Authorization": "Bearer invalid", "X-Docs-Auth": "jwt",
                   "X-Consumer-Username": "jwt:test"}):
        try:
            request(path, h)
            raise AssertionError(f"Unprotected {path}")
        except HTTPError as error:
            assert error.code in (401, 403, 404), (path, error.code)


def refs(doc, item):
    if isinstance(item, list):
        for part in item:
            refs(doc, part)
    if isinstance(item, dict):
        if "$ref" in item:
            node = doc
            assert item["$ref"].startswith("#/")
            for key in item["$ref"][2:].split("/"):
                node = node[key]
        for part in item.values():
            refs(doc, part)


def operations(doc, bearer=None):
    refs(doc, doc)
    assert not any(service in json.dumps(doc) for service in
                   ("map-align:8765", "obv-pcd:8080", "point-cloud-registration:8080"))
    assert doc["openapi"].startswith("3.1.")
    assert doc["servers"] == [{"url": "/"}]
    assert doc["security"] == [{"DigitalBearer" if (jwt if bearer is None else bearer) else "ApiKey": []}]
    operations = set()
    ids = set()
    for path, item in doc["paths"].items():
        for method, op in item.items():
            assert op["operationId"] not in ids
            ids.add(op["operationId"])
            operations.add((path, method))
            if path.endswith("/health"):
                assert op["security"] == []
            else:
                assert op.get("security", doc["security"])
                assert {"401", "403", "429"}.issubset(op["responses"])
            if path.startswith("/api/point-cloud-deviation/"):
                if path.endswith("/analyze"):
                    assert "202" in op["responses"]
                    example = op["requestBody"]["content"]["application/json"]["example"]
                    assert example["aligned_in_metres"] and example["algorithm"] == "point-cloud-deviation"
                continue
            if path.startswith("/api/v1/"):
                if not path.endswith("/health"):
                    key = "202" if method == "post" else "200"
                    content = op["responses"][key]["content"]["application/json"]
                    assert "schema" in content
                    if method == "post" and not path.endswith("/cancel"):
                        data = content["example"]["data"]
                        assert data["poll"] == "/api/v1/tasks/" + data["task_id"]
                    if path == "/api/v1/tasks" and method == "post":
                        assert {"application/json", "multipart/form-data"} <= set(op["requestBody"]["content"])
                continue
            if method == "post":
                assert "202" in op["responses"] and op["requestBody"]["content"]
                sample = op["responses"]["202"]["content"]["application/json"]["example"]
                assert sample["poll"].startswith("/api/") and sample["job_id"] in sample["poll"]
            if "/files/{name}" in path or path.endswith("/v1/convert"):
                schema = op["responses"]["200"]["content"]["application/octet-stream"]["schema"]
                assert schema["type"] == "string" and schema["format"] == "binary"
            if method == "post":
                assert any(p["name"] == "Prefer" for p in op["parameters"])
    return operations


if __name__ == "__main__":
    if not jwt and not os.getenv("OBV_API_KEY"):
        raise SystemExit("Set OBV_ACCESS_TOKEN or OBV_API_KEY")
    assert b"credential" in request("/docs", {})
    assert len(request("/_docs/scalar.js", {})) > 100000
    protected("/openapi.json")
    all_ops = operations(request("/openapi.json"))
    expected = set()
    manifests = root / "gateway/apisix/services"
    paths = sorted(manifests.glob("*.json"))
    if os.getenv("HDM_DEVIATION") == "1":
        paths.append(manifests / "extensions/point-cloud-deviation.json")
    for path in paths:
        manifest = json.loads(path.read_text(encoding="utf-8"))
        if not manifest.get("openapi"):
            continue
        name = manifest["name"]
        prefix = "/api/" + name
        protected(prefix + "/openapi.json")
        assert b"credential" in request("/docs/" + name, {})
        local = {(prefix + manifest["health"], "get")}
        for _, endpoint in sync.endpoints(manifest):
            for uri in endpoint["paths"]:
                uri = re.sub(r":(\w+)", r"{\1}", uri)
                for method in endpoint["methods"]:
                    local.add((prefix + uri, method.lower()))
        actual = operations(request(prefix + "/openapi.json"))
        assert actual == local, actual ^ local
        print(name, len(actual))
        expected.update(local)
    assert expected == all_ops, expected ^ all_ops
    print("PASS", len(all_ops), "operations")
