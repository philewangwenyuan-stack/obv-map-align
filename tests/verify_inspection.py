"""HTTPS integration. Only synthetic test projects are removed."""
from functools import partial
from project_cleanup import cleanup
from task_client import api, c, execute as run_task, other, upload as put_file
from uuid import uuid4
from inspection import reference, aligned, faces, parameters, verify, pcd

api("/tasks", auth=None, expected=401)
spec = api("/openapi.json")
assert "inspection" in spec["paths"]["/api/v2/tasks"]["post"]["requestBody"]["content"]["application/json"]["examples"]
project = c.request("POST", "/projects", {"name":"Inspection V2 synthetic"})["id"]
upload = partial(put_file, project)
execute = partial(run_task, project)
print("temporary project", project)
try:
    files = dict(reference_file_id=upload("reference.pcd",pcd(reference)),
                 aligned_file_id=upload("aligned.pcd",pcd(aligned)),
                 bim_file_id=upload("components.json",dict(faces=faces)))
    code="point-cloud-deviation"
    payload=dict(version="2.0.0",parameters=parameters,aligned_in_metres=True)
    api("/tasks",dict(project_id=project,algorithm=code,inputs=files,**payload),404,other,uuid4().hex)
    report, result = execute(code,files,**payload)
    verify(report)
    verify(result)
    assert result["review_required"] and result["quality_status"]=="NEEDS_REVIEW"
    assert report["version"]=="2.0.0" and "unassociated.pcd" in result["files"]
    print("V2 summary",result["statistics"],result["faces"][0]["plane"])
    files.pop("bim_file_id")
    neg=dict(parameters,inspection=dict(parameters["inspection"],faces=faces,direction="negative"))
    report, result=execute(code,files,**dict(payload,parameters=neg))
    assert report["selected"]==4 and result["clusters"][0]["signed_volume_m3"]<0
    report, result=execute(code,files,aligned_in_metres=True)
    assert report["version"]=="1.0.0" and "statistics" not in result
    print("PASS manifest, inline, direction, V1 compatibility, SHA-256, idempotency, ACL")
finally:
    cleanup(c.request, "/projects/" + project)

