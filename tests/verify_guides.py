"""Run against a test gateway (REG_HOST, OBV_ACCESS_TOKEN) or an isolated Docker network."""
import json
import os
from pathlib import Path
import re
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError

root = Path(__file__).resolve().parents[1]
guide = root / "services/api-docs/src/guides"
internal = os.getenv("GUIDE_TEST_INTERNAL") == "1"
host = "http://docs-check:8080" if internal else os.getenv("REG_HOST","").rstrip("/")
services = ["workface-split", "workorder-dispatch", "map-align", "obv-pcd",
            "point-cloud-registration", "v1"]
if os.getenv("HDM_DEVIATION") == "1":
    services.append("point-cloud-deviation")


def send(path, body=None, content="application/json", anonymous=False):
    headers = {"Content-Type": content}
    url = host + path
    if not anonymous:
        if internal:
            headers.update({"X-Consumer-Username":"guide-check","X-Platform-Auth":"jwt","X-Docs-Auth":"jwt"})
            if not path.endswith("openapi.json"):
                _, _, service, route = path.split("/",3)
                assert service in services
                addr = {"v1":"platform-api:8080","map-align":"map-align:8765"}.get(service,service+":8080")
                url = "http://"+addr+"/"+route
        else:
            headers["Authorization"] = "Bearer "+os.environ["OBV_ACCESS_TOKEN"]
    if isinstance(body,dict):
        body = json.dumps(body).encode()
    with urlopen(Request(url,body,headers),timeout=150) as response:
        result = response.read()
        if content.startswith("multipart"):
            return result
        return json.loads(result)


def coverage(node, path=""):
    if isinstance(node,list):
        for item in node:
            coverage(item,path)
    if not isinstance(node,dict):
        return
    for key,value in node.items():
        if key in ("examples","example","default"):
            continue
        if key in ("properties","headers"):
            for field,schema in value.items():
                assert re.search("[一-龥]",schema.get("description","")), (path,field)
        if key=="parameters" and isinstance(value,list):
            for param in value:
                assert re.search("[一-龥]",param.get("description","")), (path,param)
        coverage(value,path+"/"+key)


def check_upload(name, text):
    # Compare with trusted local files. Never execute downloaded Markdown.
    code = (guide/"upload.py").read_text(encoding="utf8").rstrip()+"\n"+(guide/(name+".py")).read_text(encoding="utf8").rstrip()
    assert text.split("```python\n")[1].split("\n```")[0].strip()==code
    scope = {"__name__":"__main__"}
    if internal:
        os.environ.update(REG_HOST=host,OBV_ACCESS_TOKEN="isolated-test")
    exec(compile(code,name,"exec"),scope)
    if name=="obv-pcd":
        assert len(scope["response"])>512
    else:
        assert scope["report"]["status"]=="accepted"


def scenario(name,path,key,value):
    r = send(path,value)
    if key in ("strip","capacity"):
        expected=doc["paths"][path]["post"]["responses"]["200"]["content"]["application/json"]["example"]
        assert r==expected, (name,key)
    if name=="v1":
        poll = r["data"]["poll"]
        assert poll.startswith("/api/v1/tasks/")
        for _ in range(120):
            time.sleep(0.5)
            task=send(poll)["data"]
            if task["status"]=="SUCCEEDED":
                break
            assert task["status"] in ("RUNNING","QUEUED"),task["status"]
        assert task["status"]=="SUCCEEDED"
        r=send(poll+"/results")["data"]["result"]
        name=value["algorithm"]
        value=value["inputs"]["request"]
    if name=="workface-split":
        assert abs(sum(o["area_m2"] for o in r["orders"])-r["valid_area_m2"])<1e-6
        assert all(o["id"] in r["geometry"] and o["area_m2"]<=value["max_area_m2"]+1e-7 for o in r["orders"])
        if key=="balanced":
            assert [o["area_m2"] for o in r["orders"]]==[42,42]
            assert not r["needs_review"] and r["requires_path_check"]
        if key=="narrow":
            assert r["components"]==2 and r["valid_area_m2"]==18
            assert sorted(o["area_m2"] for o in r["orders"])==[1,1,16]
            assert any(set(flags)=={"SMALL_AREA","SHORT_STRIP","NARROW_PASSAGE"} for flags in r["review"].values())
        if key=="simpleV2":
            assert r["unchecked"]==["passage","strip"] and r["valid_area_m2"]==4
        if key=="strip":
            assert [o["grind_m"] for o in r["orders"]]==[4,4,4]
        if key=="wall":
            assert r["components"]==2
        if key in ("column","split"):
            assert abs(r["valid_area_m2"]-44)<1e-6
    elif name=="workorder-dispatch":
        assert r["proposal_only"] and not r["unassigned"] and r["plan_version"]==value["plan_version"]
        queues={q["robot_id"]:[o["id"] for o in q["sequence"]] for q in r["queues"]}
        assert sorted(sum(queues.values(),[]))==sorted(o["id"] for o in value["orders"])
        if key in ("capacity","dispatch"):
            assert queues=={"A":["large"],"B":["small"]}
        if key=="failure":
            assert queues["B"]==["one"]
        if key=="append":
            assert queues["A"][0]=="one"
        if key in ("local","global"):
            assert queues["B"] and queues["A"]
    else:
        assert r["status"]==("placed" if path.endswith("/place") else "accepted"),r["status"]


if __name__ == "__main__":
    if not host:
        raise SystemExit("Set REG_HOST or GUIDE_TEST_INTERNAL=1")
    if internal:
        import urllib.request
        original = urllib.request.urlopen
        def local_upload(request,timeout):
            if not isinstance(request,Request) or not request.full_url.startswith(host+"/api/"):
                return original(request,timeout=timeout)
            from io import BytesIO
            return BytesIO(send(request.selector,request.data,request.get_header("Content-type")))
        urllib.request.urlopen=local_upload

    try:
        send("/openapi.json",anonymous=True)
    except HTTPError as e:
        assert e.code==401
    else:
        raise AssertionError("anonymous documentation access")
    all_docs=send("/openapi.json")
    for name in services:
        doc=send("/api/"+name+"/openapi.json")
        tag=doc["tags"][0]
        assert tag in all_docs["tags"] and tag["x-guide-version"]==doc["info"]["version"],name
        coverage(doc)
        if name == "point-cloud-deviation":
            # The published UUIDs are placeholders. Exercise real uploads via verify_deviation.py.
            assert "footprint_m" in tag["description"]
            assert "/api/point-cloud-deviation/v1/analyze" in doc["paths"]
            print(name, "guide OK")
            continue
        text=tag["description"]
        if "```python" in text:
            check_upload(name,text)
        for path,ops in doc["paths"].items():
            media=ops.get("post",{}).get("requestBody",{}).get("content",{}).get("application/json",{})
            if name=="obv-pcd":
                continue  # Viewing requires a private upstream credential. Exercise ZIP above.
            if "example" in media:
                scenario(name,path,"default",media["example"])
            for key,case in media.get("examples",{}).items():
                scenario(name,path,key,case["value"])
                time.sleep(.55)
        print(name,"OK",flush=True)
