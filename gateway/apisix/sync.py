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


JWT_ONLY = os.environ.get("OBV_JWT_ONLY") == "1"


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
    for uid, endpoint in endpoints(service):
        configure_route(service, allowed, upstream, prefix, uid, endpoint)
    health = service["health"]
    uris = [prefix + health]
    if service.get("legacy"):
        uris.append(health)
    request("PUT", "routes/" + upstream + "-health", {
        "name": upstream + "-health", "uris": uris, "methods": ["GET"],
        "upstream_id": upstream, "plugins": {"proxy-rewrite": {"uri": health, "headers": {"remove": ["Authorization", "X-API-Key", "X-User-Id", "X-Tenant-Id"]}}},
    })


def endpoints(service):
    # Existing POST-only manifests keep their route IDs and shared quotas.
    if service.get("async_jobs"):
        yield "obv-" + service["name"] + "_jobs", {"methods": ["GET"], "paths": ["/v1/jobs/:id", "/v1/jobs/:id/result"]}
    if "routes" not in service:
        yield "obv-" + service["name"], {"methods": ["POST"], "paths": service["paths"]}
        return
    if not service["routes"] or "paths" in service:
        raise ValueError("Specify either paths or a nonempty routes list")
    for endpoint in service["routes"]:
        if not re.fullmatch(r"[a-z][a-z0-9-]{0,20}", endpoint["id"]):
            raise ValueError("Invalid route ID")
        yield "obv-" + service["name"] + "_" + endpoint["id"], endpoint


def validate_routes(service, routes):
    seen = set()
    if JWT_ONLY and not jwt_enabled(service):
        raise ValueError("JWT-only requires JWT support for every service")
    health = service["health"]
    if not re.fullmatch(r"/[A-Za-z0-9_/-]+", health):
        raise ValueError("Expected a static health path")
    for uid, endpoint in endpoints(service):
        methods = endpoint["methods"]
        if not methods or not isinstance(methods, list) or set(methods) - {"GET", "POST", "PUT", "DELETE"}:
            raise ValueError("Unsupported methods")
        if endpoint.get("websocket", False) and methods != ["GET"]:
            raise ValueError("WebSocket requires GET")
        if not endpoint["paths"] or len(uid) > 60 or uid in routes or uid + '-jwt' in routes or uid.endswith("-jwt"):
            raise ValueError("Missing paths, duplicate or oversized route ID")
        for path in endpoint["paths"]:
            if not re.fullmatch(r"(?:/(?:[a-zA-Z0-9_.-]+|:[a-zA-Z][a-zA-Z0-9_]*))+", path) or any(
                part in (".", "..") for part in path.split("/")
            ) or path in (health, "/metrics"):
                raise ValueError("Invalid or reserved path")
            for method in methods:
                key = method, re.sub(r":[^/]+", ":", path)
                if key in seen:
                    raise ValueError("Duplicate method and path")
                seen.add(key)
        if not JWT_ONLY:
            routes.add(uid)
        if jwt_enabled(service):
            routes.add(uid + "-jwt")


def configure_route(service, allowed, upstream, prefix, uid, endpoint, *, docs=False):
    paths = [prefix + path for path in endpoint["paths"]]
    if service.get("legacy") and endpoint["methods"] == ["POST"]:
        paths.extend(endpoint["paths"])
    annotate = ("return function(conf,ctx) "
                "ctx.var.obv_api=ctx.var.request_method .. ' ' .. (ctx.curr_req_matched._path or ctx.route_id); ")
    route = {
        "name": uid, "uris": paths, "methods": endpoint["methods"],
        "enable_websocket": endpoint.get("websocket", False), "upstream_id": upstream,
        "plugins": {
            "serverless-pre-function": {
                "phase": "rewrite",
                "functions": [annotate + "if not ctx.var.http_x_api_key then return 401, {message='Missing API key'} end end"],
            },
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
    if service.get("name") == "v1":
        route["plugins"]["proxy-rewrite"]["headers"]["set"]["X-Platform-Auth"] = "key"
    if docs:
        route["plugins"]["proxy-rewrite"]["headers"]["set"]["X-Docs-Auth"] = "key"
    if not JWT_ONLY and not service.get("jwt_required"):
        request("PUT", "routes/" + uid, route)
    if jwt_enabled(service):
        # Match Authorization before the API-key route, including mixed credentials.
        route["name"] += "-jwt"
        route["priority"] = 100
        if uid.startswith("hdm-deviation-"):
            route["priority"] = 120
            if endpoint.get("vars"):
                route["vars"] = endpoint["vars"]
        if not JWT_ONLY and not service.get("jwt_required"):
            route["vars"] = [["http_authorization", "~~", ".+"]]
        plugins = route["plugins"]
        del plugins["key-auth"], plugins["consumer-restriction"]
        plugins["serverless-pre-function"] = {
            "phase": "rewrite",
            "functions": [annotate + "return require('apisix.obv_jwt').authenticate(ctx) end"],
        }
        plugins["proxy-rewrite"]["headers"]["remove"] = ["Authorization", "X-Tenant-Id"]
        if service.get("name") == "v1":
            plugins["proxy-rewrite"]["headers"]["set"]["X-Platform-Auth"] = "jwt"
        if docs:
            plugins["proxy-rewrite"]["headers"]["set"]["X-Docs-Auth"] = "jwt"
        request("PUT", "routes/" + uid + "-jwt", route)


def configure_docs(services, clients, routes, active):
    published = [s for s in services if s.get("openapi") is True]
    if not published:
        return
    uid = "obv-api-docs"
    active.add(uid)
    request("PUT", "upstreams/" + uid, {
        "name": uid, "type": "roundrobin", "nodes": {"api-docs:8080": 1},
        "retries": 0, "timeout": {"connect": 3, "send": 5, "read": 10},
    })
    # The bootstrap page contains no specification. Only the JSON endpoint
    # is permitted to fetch the protected catalogue after authentication.
    shell = uid + "-shell"
    routes.add(shell)
    mode = "jwt" if JWT_ONLY else ("both" if os.getenv("OBV_DIGITAL_JWT") == "1" else "key")
    request("PUT", "routes/" + shell, {
        "name": shell, "uris": ["/docs", "/docs/", "/docs/:service", "/_docs/:file"],
        "methods": ["GET"], "upstream_id": uid,
        "plugins": {"proxy-rewrite": {"headers": {
            "remove": ["Authorization", "X-API-Key", "Cookie"], "set": {"X-Docs-Mode": mode}}}},
    })
    spec = {"rate": 6, "burst": 10, "concurrency": 16, "digital_jwt": True}
    paths = ["/openapi.json"] + ["/api/" + s["name"] + "/openapi.json" for s in published]
    configure_route(spec, list(clients), uid, "", uid, {"methods": ["GET"], "paths": paths}, docs=True)
    if not JWT_ONLY:
        routes.add(uid)
    if jwt_enabled(spec):
        routes.add(uid + "-jwt")


def configure_tasks(bridge=False):
    service = json.loads((ROOT / "tasks-v2.json").read_text(encoding="utf-8"))
    if not jwt_enabled(service) or not all(os.getenv(k) == "1" for k in
                                           ("HDM_CENTER", "HDM_DEVIATION", "HDM_TASKS")):
        raise ValueError("Tasks v2 requires JWT and both data services")
    validate_routes(service, set())
    upstream = "hdm-tasks"
    if bridge:
        service["target"] = "hdm-bridge-entry:8080"
    request("PUT", "upstreams/" + upstream, {
        "name": upstream, "type": "roundrobin", "nodes": {service["target"]: 1},
        "retries": 0, "timeout": {"connect": 5, "send": 10, "read": service["timeout"]},
    })
    for _, endpoint in endpoints(service):
        configure_route(service, [], upstream, "/api/v2", "hdm-tasks-" + endpoint["id"], endpoint)


def configure_center():
    # Independent upstream keeps the existing in-memory task instance untouched.
    service = json.loads((ROOT / "file-center.json").read_text(encoding="utf-8"))
    if not jwt_enabled(service) or os.getenv("HDM_CENTER") != "1":
        raise ValueError("File center requires digital JWT and the data overlay")
    service["jwt_required"] = True
    validate_routes(service, set())
    upstream = "hdm-center-api"
    request("PUT", "upstreams/" + upstream, {
        "name": upstream, "type": "roundrobin", "nodes": {service["target"]: 1},
        "retries": 0, "timeout": {"connect": 5, "send": 90, "read": service["timeout"]},
    })
    for _, endpoint in endpoints(service):
        configure_route(service, [], upstream, "/api/v1", "hdm-" + endpoint["id"], endpoint)


def configure_deviation():
    service = json.loads((ROOT / "point-cloud-deviation.json").read_text(encoding="utf-8"))
    if not jwt_enabled(service) or os.getenv("HDM_DEVIATION") != "1" or os.getenv("HDM_CENTER") != "1":
        raise ValueError("Deviation requires digital JWT and the file center")
    validate_routes(service, set())
    upstream = "hdm-point-cloud-deviation"
    request("PUT", "upstreams/" + upstream, {
        "name": upstream, "type": "roundrobin", "nodes": {service["target"]: 1},
        "retries": 0, "timeout": {"connect": 5, "send": 30, "read": service["timeout"]},
    })
    for _, endpoint in endpoints(service):
        configure_route(service, [], upstream, "/api/v1", "hdm-deviation-" + endpoint["id"], endpoint)
    extension = json.loads((ROOT / "services/extensions/point-cloud-deviation.json").read_text(encoding="utf-8"))
    validate_routes(extension, set())
    prefix = "/api/" + extension["name"]
    for _, endpoint in endpoints(extension):
        configure_route(service, [], upstream, prefix, "hdm-deviation-alias-" + endpoint["id"], endpoint)
    request("PUT", "routes/hdm-deviation-health", {
        "name": "hdm-deviation-health", "uri": prefix + "/health", "methods": ["GET"],
        "upstream_id": upstream, "plugins": {"proxy-rewrite": {
            "uri": "/health", "headers": {"remove": ["Authorization", "X-API-Key", "Cookie"]}}},
    })
    # Read-only replicas pick up the extended registry without disrupting active tasks.
    for instance in ("hdm-catalog", "hdm-docs"):
        request("PUT", "upstreams/" + instance, {
            "name": instance, "type": "roundrobin", "nodes": {instance + ":8080": 1},
            "retries": 0, "timeout": {"connect": 3, "send": 5, "read": 10},
        })
    configure_route(service, [], "hdm-catalog", "/api/v1", "hdm-deviation-catalog", {
        "methods": ["GET"], "paths": ["/algorithms", "/algorithms/point-cloud-deviation/versions"]})
    configure_route({**service, "name": "api-docs"}, [], "hdm-docs", "", "hdm-deviation-docs", {
        "methods": ["GET"], "paths": ["/openapi.json", prefix + "/openapi.json"]}, docs=True)


def reconcile():
    clients = load_clients()
    services = [json.loads(path.read_text(encoding="utf-8")) for path in sorted((ROOT / "services").glob("*.json"))]
    names = set()
    routes = set()
    for service in services:
        name = service["name"]
        if name in ("api-docs", "api-docs-shell") or not re.fullmatch(r"[a-z][a-z0-9-]{0,48}", name) or name in names or name.endswith(("-health", "-jwt")):
            raise ValueError("Invalid or duplicate service name")
        if service.get("legacy") and name != "map-align":
            raise ValueError("Only map-align owns the existing root paths")
        names.add(name)
        validate_routes(service, routes)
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
    if os.getenv("HDM_CENTER") == "1":
        configure_center()
    if os.getenv("HDM_DEVIATION") == "1":
        configure_deviation()
    if os.getenv("HDM_TASKS") == "1":
        configure_tasks()
    # Retire only this platform's managed routes before removing upstreams.
    active = {"obv-" + name for name in names}
    routes.update(uid + "-health" for uid in active)
    configure_docs(services, clients, routes, active)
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
    if sys.argv[1:] == ["tasks-bridge"]:
        configure_tasks(bridge=True)
    elif sys.argv[1:] == ["tasks"]:
        configure_tasks()
    elif sys.argv[1:] == ["deviation"]:
        configure_deviation()
    elif sys.argv[1:] == ["center"]:
        configure_center()
    elif sys.argv[1:] == ["init"]:
        load_clients()
        if not ADMIN.exists():
            ADMIN.write_text(secrets.token_hex(32))
        os.chmod(ADMIN, 0o444)
    else:
        reconcile()
