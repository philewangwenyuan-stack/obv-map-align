"""Run from a checkout with the server .env and secrets installed."""
import argparse
import http.client
import json
import os
from pathlib import Path
import ssl
import subprocess
import time
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
COMPOSE = ["docker", "compose", "-f", "compose.yaml", "-f", "compose.jwt.yaml",
           "-f", "compose.override.yaml", "--profile", "monitoring"]


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def check_tls(domain):
    cert = "secrets/tls/fullchain.pem"
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, "secrets/tls/privkey.pem", password="")
    info = ssl._ssl._test_decode_cert(cert)
    require(ssl.cert_time_to_seconds(info["notBefore"]) <= time.time() <
            ssl.cert_time_to_seconds(info["notAfter"]), "Certificate outside validity period")
    names = [v.lower() for k, v in info["subjectAltName"] if k == "DNS"]
    require(domain.lower() in names or "*." + domain.lower().partition(".")[2] in names,
            "TLS hostname mismatch")


def probe(host, port, secure=False):
    client = http.client.HTTPSConnection if secure else http.client.HTTPConnection
    paths = [("GET", "/api/" + p.stem + "/health", 200)
             for p in Path("gateway/apisix/services").glob("*.json")]
    paths += [("POST", "/api/map-align/v1/align", 401),
              ("POST", "/api/obv-pcd/v1/convert", 401),
              ("POST", "/api/point-cloud-registration/v1/align", 401),
              ("GET", "/api/point-cloud-registration/v1/jobs/42", 401)]
    for method, path, expected in paths:
        for attempt in range(20):
            conn = client(host, port, timeout=5)
            try:
                conn.request(method, path)
                status = conn.getresponse().status
                if status == expected:
                    break
            except (OSError, http.client.HTTPException):
                status = "unreachable"
            finally:
                conn.close()
            time.sleep(2)
        require(status == expected, f"{host} {method} {path}: {status}, expected {expected}")
    print(host, "health and authentication OK")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    os.chdir(ROOT)
    require(Path(".env").is_file(), "Missing .env")
    for name in ("api-keys", "digital-jwt-key", "grafana-password"):
        require((Path("secrets") / name).read_bytes().strip(), "Empty " + name)
    # Never print resolved compose config: it contains credentials.
    config = json.loads(subprocess.check_output(COMPOSE + ["config", "--format", "json"]))
    services = config["services"]
    env = services["sync"]["environment"]
    require(env.get("OBV_JWT_ONLY") == env.get("OBV_DIGITAL_JWT") == "1", "JWT misconfigured")
    domain = services["caddy"]["environment"]["OBV_PUBLIC_DOMAIN"]
    check_tls(domain)
    remote = services["frpc"]["environment"]
    watch = urlsplit(services["tunnel-watch"]["environment"]["OBV_WATCH_URL"])
    port = int(remote["OBV_FRP_REMOTE_PORT"])
    require(watch.scheme == "https" and watch.hostname == domain and (watch.port or 443) == port
            and watch.path == "/health", "Watch URL must match the public HTTPS endpoint")
    require(domain != "obv.example.com" and remote["OBV_FRP_SERVER"] != "203.0.113.10",
            "Replace example settings")
    plan = services["point-cloud-registration"]["environment"]
    workers = int(plan["PCD_WORKERS"])
    threads = [int(v) for v in plan["PCD_THREADS"].split(",")]
    require(1 <= workers <= 8 and len(threads) in (1, workers)
            and all(1 <= n <= 16 for n in threads), "Invalid PCD_WORKERS or PCD_THREADS")
    if not services["obv-pcd"]["environment"].get("BIMBASE_URL"):
        print("BIMBASE_URL unset: BIMBase Viewing unavailable")
    print("Preflight OK")
    if args.apply:
        subprocess.run(COMPOSE + ["up", "-d", "--build"], check=True)
        binding = services["gateway"]["ports"][0]
        host = binding.get("host_ip") or "127.0.0.1"
        probe("127.0.0.1" if host == "0.0.0.0" else host, int(binding["published"]))
        probe(domain, port, True)


if __name__ == "__main__":
    main()
