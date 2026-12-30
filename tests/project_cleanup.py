"""Only pass a new synthetic project created in this test run."""
import time


def cleanup(call, project):
    directory = project + "/files"
    for item in call("GET", directory)["items"]:
        path = "/files/" + item["id"]
        meta = call("GET", path)
        refs = meta.get("references", {})
        if refs.get("active"):
            raise RuntimeError("refusing cleanup during active task")
        if meta["state"] == "deleting":
            continue
        if meta["state"] == "ready" and any(refs.values()):
            confirm = dict(sha256=meta["sha256"], references=refs)
            result = call("POST", path + "/retire", confirm)
        else:
            result = call("DELETE", path)
        if result["state"] == "trashed":
            confirm = dict(sha256=meta["sha256"], references=refs)
            call("POST", path + "/purge", confirm)
    for _ in range(300):
        if not call("GET", directory)["items"]:
            call("DELETE", project)
            print("cleanup PASS")
            return
        time.sleep(2)
    raise TimeoutError("pending cleanup in " + project)

