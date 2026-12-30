"""HTTPS integration. Only synthetic test projects are removed."""
from functools import partial
from project_cleanup import cleanup
from task_client import api, c, execute as run_task, other, upload as put_file, root, wait
from uuid import uuid4
from fixture import ref, scan, options, pcd
import runpy
import json

def sample(name):
    files = {}

    def capture(path, files, data):
        captured.update(files)
        return b"DATA binary" if name == "obv-pcd" else b'{"status":"accepted"}'

    captured = files
    runpy.run_path(str(root / "services/api-docs/src/guides" / (name+".py")),
                   init_globals=dict(upload=capture, json=json))
    return {k: val[1] for k, val in files.items()}

api("/tasks", auth=None, expected=401)
spec = api("/openapi.json")
assert sum(len(v) for v in spec["paths"].values()) == 8
project = c.request("POST", "/projects", {"name":"P0 synthetic verification"})["id"]
upload = partial(put_file, project)
execute = partial(run_task, project)
print("temporary project", project)
try:
    split = dict(surface_id="demo", polygon=[[0,0],[12,0],[12,1],[0,1]],
                 width_m=1, overlap=0, wall_clearance_m=0, max_area_m2=4)
    f = upload("split.json", split)
    d = dict(project_id=project, name="planning", kind="planning", frame="local", unit="m", file_id=f)
    v = api("/datasets", d)
    assert api("/datasets", d) == v and v["revision"] == 1
    api("/datasets", dict(d, frame="other"), 409)
    api("/datasets", d, 404, other)
    report, _ = execute("workface-split", {}, dataset_versions={"request":v["version_id"]})
    units = report["result"]["orders"]
    assert len(units) == 3
    units[0].update(status="ASSIGNED", robot_id="A")
    plan = dict(plan_version="v1", orders=units, robots=[
        dict(id="A", pose=[0,0], capabilities=["grind"], remaining_area_m2=12,
             grind_mps=.25, travel_mps=1, turn_rad_s=1)])
    req = upload("dispatch.json", plan)
    assert api("/datasets", dict(d,file_id=req))["revision"] == 2
    assert len(api("/datasets?project_id="+project)["items"]) == 2
    report, _ = execute("workorder-dispatch", {"request":req})
    assert report["result"]["proposal_only"]
    data = sample("map-align")
    files = {k:upload(k,val) for k,val in data.items()}
    execute("map-align",files,parameters={"reference_grid_pose_in_obv":dict(x_m=0,y_m=0,yaw_rad=0)})
    _, out = execute("obv-pcd", {"model":upload("bim.zip",sample("obv-pcd")["file"])},
                     parameters={"resolution_m":.1})
    assert "model.pcd" in out["files"]
    cloud = upload("reg.pcd",sample("point-cloud-registration")["moving_pcd"])
    _, out = execute("point-cloud-registration",dict(reference_pcd=cloud,moving_pcd=cloud))
    assert "aligned.pcd" in out["files"]
    report, out = execute("point-cloud-deviation",dict(reference_file_id=upload("ref.pcd",pcd(ref)),
        aligned_file_id=upload("scan.pcd",pcd(scan))), aligned_in_metres=True,parameters=options)
    assert len(out["files"]) == 8
    items = api("/tasks?project_id="+project)["items"]
    assert len(items) == len({x["algorithm"] for x in items}) == 6
    assert not api("/tasks?project_id="+project,auth=other)["items"]
    payload = dict(project_id=project, algorithm="workface-split",inputs={"request":f})
    api("/tasks", payload, 404, other, uuid4().hex)
    bad = api("/tasks", dict(payload,inputs={"request":cloud}),202,key=uuid4().hex)
    assert wait("/tasks/"+bad["task_id"],"FAILED")["attempt"] == 1
    path = "/tasks/"+api("/tasks",payload,202,key=uuid4().hex)["task_id"]
    api(path+"/cancel",{})
    wait(path,"CANCELLED")
    api(path+"/retry",{})
    wait(path)
    print("PASS list, SHA-256, ACL, malformed input, cancel, retry")
finally:
    cleanup(c.request, "/projects/" + project)

