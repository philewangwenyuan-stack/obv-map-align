# 合成三面墙和地面，现场云与参考云相同，便于核对变换方向。
import struct
pts = []
for i in range(120):
    for j in range(60):
        x,y = i/10,j/10
        pts.extend([(x,y,0),(x,0,y),(0,x,y)])
        if i<45:
            pts.append((x,3,y))
n = len(pts)
pcd = (f"VERSION .7\nFIELDS x y z\nSIZE 4 4 4\nTYPE F F F\nCOUNT 1 1 1\nWIDTH {n}\nHEIGHT 1\nPOINTS {n}\nDATA binary\n").encode()
pcd += b"".join(struct.pack("<fff",*p) for p in pts)
response = upload("/api/point-cloud-registration/v1/align",
    files={k:(k+".pcd",pcd) for k in ["reference_pcd","moving_pcd"]},
    data={"options":json.dumps({"pose_only":True})})

report = json.loads(response)
assert report["status"] in ["accepted","needs_review","no_match"]
print(report["status"], report.get("aligned_pose"), report.get("review_reasons"))
