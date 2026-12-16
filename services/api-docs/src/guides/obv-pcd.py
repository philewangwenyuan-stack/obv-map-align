# 生成一块直角三角形地板，边长 4 米和 3 米。无需真实 BIM 文件。
import base64, io, struct, zipfile
mesh = base64.b64decode("RFJBQ08CAgEBAAAAAwEAAQAAAQf/AREB/wAAAQAJAwAAAgABAQAPA1UVL60qAwRwgREAAkAAAAAQAAEAAAAAAP8/AAAAAAAAAAAAAAAAAAAAAIBADg==")
ext = {"KHR_draco_mesh_compression":{"bufferView":0,"attributes":{"POSITION":0}}}
g = {"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
     "meshes":[{"primitives":[{"extensions":ext,"attributes":{"POSITION":0}}]}],
     "accessors":[{"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[4,3,0]}],
     "extensionsRequired":list(ext),"extensionsUsed":list(ext),
     "buffers":[{"byteLength":len(mesh)}],"bufferViews":[{"buffer":0,"byteLength":len(mesh)}]}
def chunk(kind, data, pad):
    data += pad * (-len(data)%4)
    return struct.pack("<I",len(data)) + kind + data
body = chunk(b"JSON",json.dumps(g).encode(),b" ") + chunk(b"BIN\0",mesh,b"\0")
glb = struct.pack("<4sII",b"glTF",2,len(body)+12)+body
ft = b'{"BATCH_LENGTH":0}  '
tile = struct.pack("<4s6I",b"b3dm",1,28+len(ft)+len(glb),len(ft),0,0,0)+ft+glb
archive = io.BytesIO()
with zipfile.ZipFile(archive,"w") as z:
    z.writestr("manifest.json",json.dumps({"asset":{"version":"1.0","gltfUpAxis":"Z"},
               "root":{"content":{"uri":"floor.b3dm"}}}))
    z.writestr("floor.b3dm",tile)
response = upload("/api/obv-pcd/v1/convert",
    files={"file":("demo.zip",archive.getvalue())},data={"resolution_m":"0.1"})

assert b"DATA binary" in response[:512]
print("PCD 字节数", len(response))
