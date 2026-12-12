"""Regression: known yaw and translation, then a plane without structures."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import numpy as np


def save(path, p):
    with open(path, "wb") as f:
        n = len(p)
        f.write(f"VERSION 0.7\nFIELDS x y z\nTYPE F F F\nSIZE 4 4 4\nWIDTH {n}\nHEIGHT 1\nPOINTS {n}\nDATA binary\n".encode())
        p.astype("<f4").tofile(f)


with open(sys.argv[2], "rb") as f:
    while not f.readline().startswith(b"DATA binary"):
        if f.tell() > 8192 or f.peek(1) == b"":
            raise ValueError("expected binary XYZ reference")
    a = np.fromfile(f, "<f4").reshape(-1, 3)
theta = np.deg2rad(36.7)
r = np.array([[np.cos(theta), -np.sin(theta), 0], [np.sin(theta), np.cos(theta), 0], [0, 0, 1]])
t = np.array([15.2, -3.7, 8.75])
with tempfile.TemporaryDirectory() as tmp:
    def run(p):
        path = Path(tmp) / "moving.pcd"
        save(path, p)
        subprocess.run([sys.argv[1], sys.argv[2], str(path), tmp], check=True)
        return json.loads((Path(tmp) / "result.json").read_text())
    j = run((a[::5] - t) @ r)
    m = np.array(j["candidate_pose"]["matrix"])
    print("translation error (m)", np.linalg.norm(m[:3, 3] - t), "yaw error (deg)", abs(j["candidate_pose"]["yaw_deg"] - 36.7))
    assert j["status"] == "accepted" and np.linalg.norm(m[:3, 3] - t) < .04
    assert abs(j["candidate_pose"]["yaw_deg"] - 36.7) < .15
    j = run(np.column_stack([a[:2000, :2], np.zeros(2000)]))
    assert j["status"] == "no_match" and j["aligned_pose"] is None
