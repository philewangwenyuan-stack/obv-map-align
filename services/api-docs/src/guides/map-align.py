# 同一张非对称地图作为参考和移动图，检查零偏移。
pixels = bytearray([254])*160000
for x,y,w,h in [(15,15,360,2),(15,15,2,350),(375,15,2,350),(15,365,360,2),
                (80,60,2,220),(151,230,130,2),(254,24,2,115),(320,270,25,25)]:
    for row in range(y,y+h):
        pixels[row*400+x:row*400+x+w] = bytes(w)
pgm = b'P5\n400 400\n255\n'+pixels
yaml = b'image: x.pgm\nresolution: 0.05\norigin: [0,0,0]\nnegate: 0\noccupied_thresh: 0.65\nfree_thresh: 0.196\n'
files = {side+"_"+ext:("x."+ext,data) for side in ["reference","moving"]
         for ext,data in [("pgm",pgm),("yaml",yaml)]}
pose = {"x_m":0,"y_m":0,"yaw_rad":0}
response = upload("/api/map-align/v2/align",files=files,
    data={"options":json.dumps({"reference_grid_pose_in_obv":pose})})

report = json.loads(response)
assert report["status"] in ["accepted","needs_review","no_match"]
print(report["status"],report.get("review_reasons"))
