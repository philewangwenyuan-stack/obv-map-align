"""Validate live Grafana provisioning and queries without logging credentials."""
import base64
import json
import os
from pathlib import Path
from urllib.parse import urlencode
from urllib.request import Request, urlopen

password = Path(os.getenv("OBV_GRAFANA_PASSWORD_PATH", "secrets/grafana-password")).read_text().strip()
auth = base64.b64encode(("admin:" + password).encode()).decode()


def get(path):
    req = Request("http://127.0.0.1:3000/api/" + path, headers={"Authorization": "Basic " + auth})
    with urlopen(req, timeout=10) as response:
        return json.load(response)


def query(expr):
    path = "datasources/proxy/uid/obv-prometheus/api/v1/query?"
    return get(path + urlencode({"query": expr}))["data"]["result"]


for path in sorted(Path("monitoring/grafana/dashboards").glob("*.json")):
    board = json.loads(path.read_text(encoding="utf-8"))
    live = get("dashboards/uid/" + board["uid"])["dashboard"]
    assert len(live["panels"]) == len(board["panels"])
    populated = 0
    for panel, expected in zip(live["panels"], board["panels"]):
        expr = panel["targets"][0]["expr"]
        assert expr == expected["targets"][0]["expr"]
        values = query(expr.replace("$__range", "1h"))
        populated += any(v["value"][1] != "NaN" for v in values)
    print(board["uid"], "queries OK", len(live["panels"]), "with samples", populated)

for expr, minimum in [("probe_success", 9), ("up", 13)]:
    targets = query(expr)
    assert len(targets) >= minimum, expr
    for target in targets:
        assert target["value"][1] == "1", target["metric"]
    print(expr, len(targets), "OK")
