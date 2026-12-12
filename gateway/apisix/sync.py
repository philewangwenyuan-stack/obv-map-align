"""Reconcile platform-owned APISIX resources over the loopback Admin API."""
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import sys
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

ROOT = Path(__file__).parent
ADMIN = Path("/state/admin")
BASE = "http://127.0.0.1:9180/apisix/admin/"


def request(method, path, value=None):
    data = json.dumps(value).encode() if value is not None else None
    headers = {"X-API-KEY": ADMIN.read_text().strip(), "Content-Type": "application/json"}
    req = Request(BASE + path, data=data, headers=headers, method=method)
    try:
        with urlopen(req, timeout=5) as response:
            return json.load(response)
    except HTTPError as error:
        if method == "GET" and path.endswith("/credentials") and error.code == 404:
            return {"list": []}
        # Admin errors can echo credentials. Keep response bodies out of logs.
        raise RuntimeError(f"{method} {path} returned HTTP {error.code}") from None


def load_clients():
    clients = {}
    seen = set()
    for line in Path("/run/secrets/obv_keys").read_text().splitlines():
        parts = line.split()
        if len(parts) != 2 or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", parts[0]):
            raise ValueError("Invalid client ID or key file format")
        name, key = parts
        if not re.fullmatch(r"[a-f0-9]{64}", key) or key in seen:
            raise ValueError("Expected unique 64-character lowercase hexadecimal keys")
        seen.add(key)
        clients.setdefault(name, []).append(key)
    if not clients:
        raise ValueError("At least one client is required")
    return clients


def jwt_enabled(service):
    return os.environ.get("OBV_DIGITAL_JWT") == "1" and service.get("digital_jwt") is True


def configure(service, clients):
    name = service["name"]
    allowed = service["clients"]
    if allowed == ["*"]:
        allowed = list(clients)
    if not allowed or not set(allowed).issubset(clients):
        raise ValueError(f"Invalid client allowlist for {name}")
    upstream = "obv-" + name
    request("PUT", "upstreams/" + upstream, {
        "name": upstream, "type": "roundrobin", "nodes": {service["target"]: 1},
        "retries": 0, "timeout": {"connect": 5, "send": 60, "read": service["timeout"]},
    })
    prefix = "/api/" + name
    paths = [prefix + path for path in service["paths"]]
    if service.get("legacy"):
        paths.extend(service["paths"])
    route = {
        "name": upstream, "uris": paths, "methods": ["POST"], "upstream_id": upstream,
        "plugins": {
            "key-auth": {"header": "X-API-Key", "hide_credentials": True},
            "consumer-restriction": {"whitelist": allowed},
            "proxy-rewrite": {"regex_uri": ["^" + prefix + "(/.*)$", "$1"],
                              "headers": {"remove": ["Authorization", "X-User-Id", "X-Tenant-Id"], "set": {"X-Request-ID": "$request_id"}}},
            "limit-req": {"rate": service["rate"], "burst": service["burst"],
                          "nodelay": True, "key": "consumer_name", "rejected_code": 429,
                          "policy": "redis", "redis_host": "redis", "redis_port": 6379},
            "limit-conn": {"conn": service["concurrency"], "burst": 0, "default_conn_delay": 0.1,
                           "key_type": "var", "key": "route_id", "rejected_code": 429},
            "prometheus": {},
        },
    }
    request("PUT", "routes/" + upstream, route)
    if jwt_enabled(service):
        # Match Authorization before the API-key route, including mixed credentials.
        route["name"] += "-jwt"
        route["priority"] = 100
        route["vars"] = [["http_authorization", "~~", ".+"]]
        plugins = route["plugins"]
        del plugins["key-auth"], plugins["consumer-restriction"]
        plugins["serverless-pre-function"] = {
            "phase": "rewrite",
            "functions": ["return function(conf, ctx) return require('apisix.obv_jwt').authenticate(ctx) end"],
        }
        plugins["proxy-rewrite"]["headers"]["remove"] = ["Authorization", "X-Tenant-Id"]
        request("PUT", "routes/" + upstream + "-jwt", route)
    health = service["health"]
    uris = [prefix + health]
    if service.get("legacy"):
        uris.append(health)
    request("PUT", "routes/" + upstream + "-health", {
        "name": upstream + "-health", "uris": uris, "methods": ["GET"],
        "upstream_id": upstream, "plugins": {"proxy-rewrite": {"uri": health}},
    })


def reconcile():
    clients = load_clients()
    services = [json.loads(path.read_text()) for path in sorted((ROOT / "services").glob("*.json"))]
    names = set()
    for service in services:
        name = service["name"]
        if not re.fullmatch(r"[a-z][a-z0-9-]{0,48}", name) or name in names or name.endswith(("-health", "-jwt")):
            raise ValueError("Invalid or duplicate service name")
        if service.get("legacy") and name != "map-align":
            raise ValueError("Only map-align owns the existing root paths")
        names.add(name)
    if "map-align" not in names:
        raise ValueError("Missing map-align configuration")
    for attempt in range(60):
        try:
            request("GET", "routes")
            break
        except (URLError, RuntimeError, TimeoutError):
            if attempt == 59:
                raise
            time.sleep(1)
    for name, keys in clients.items():
        request("PUT", "consumers/" + name, {"username": name, "labels": {"owner": "obv"}})
        path = "consumers/" + name + "/credentials"
        current = {item["key"].rsplit("/", 1)[-1] for item in request("GET", path)["list"]}
        wanted = set()
        for key in keys:
            credential_id = "obv-" + hashlib.sha256(key.encode()).hexdigest()[:20]
            wanted.add(credential_id)
            request("PUT", path + "/" + credential_id, {"plugins": {"key-auth": {"key": key}}})
        for obsolete in current - wanted:
            if obsolete.startswith("obv-"):
                request("DELETE", path + "/" + obsolete)
    for service in services:
        configure(service, clients)
    # Retire only this platform's managed routes before removing upstreams.
    active = {"obv-" + name for name in names}
    routes = active | {uid + "-health" for uid in active}
    routes.update("obv-" + s["name"] + "-jwt" for s in services if jwt_enabled(s))
    for kind, keep in [("routes", routes), ("upstreams", active)]:
        for item in request("GET", kind)["list"]:
            uid = item["key"].rsplit("/", 1)[-1]
            if uid.startswith("obv-") and uid not in keep:
                request("DELETE", kind + "/" + uid)
    for item in request("GET", "consumers")["list"]:
        consumer = item["value"]
        if consumer.get("labels", {}).get("owner") == "obv" and consumer["username"] not in clients:
            request("DELETE", "consumers/" + consumer["username"])
    print(f"Configured {len(services)} services and {len(clients)} clients")


if __name__ == "__main__":
    if sys.argv[1:] == ["init"]:
        load_clients()
        if not ADMIN.exists():
            ADMIN.write_text(secrets.token_hex(32))
        os.chmod(ADMIN, 0o444)
    else:
        reconcile()
