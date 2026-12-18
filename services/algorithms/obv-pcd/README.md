# HDM算法平台 · 轻量化模型转 PCD

[统一调度与异步接口](../../../docs/algorithm-runtime.md)。Rust 负责 HTTP 和任务管理，C++20 转换器从第 4 步开始工作。调用方完成 SPLM 查询、BIMBase OAuth 和 Viewing 转换结果查询。服务不连接数据库，不需要 ClientSecret。它根据清单请求几何分片，按 5 cm 默认步长采样并返回二进制附件。坐标为模型局部坐标，单位为米。

## 部署

从平台根目录部署。沿用现有网关、鉴权和项目名称。在部署机 .env 增加 BIMBASE_URL，填受信的 BIMBase 服务根地址，包含协议和端口，不带 /bimserver。未配置时仍可上传 ZIP。生产环境应使用 HTTPS 或受保护的内网链路，明文 HTTP 会暴露访问令牌。仅允许服务端定义上游地址。不要把实际令牌写入示例、日志或 Git。

```sh
docker compose config --quiet
docker compose up -d --build obv-pcd
docker compose run --rm --no-deps sync
curl -fsS http://127.0.0.1:8765/api/obv-pcd/health
```

以上命令假设网关已运行。Linux 使用多个配置文件时按现有环境显式设置 COMPOSE_FILE=compose.yaml:compose.jwt.yaml:compose.override.yaml，Windows 使用分号。升级后如已启用监控，重启 Prometheus 以加载健康探测。网关业务指标随请求自动出现。默认一个按需启动的计算进程，支持有界排队，空闲 120 秒回收。加 Prefer: respond-async 可异步提交。

## HTTP

- GET /api/obv-pcd/health 返回服务存活状态，不检查上游令牌或模型可用性。
- POST /api/obv-pcd/v1/convert 由 APISIX 转发至 /v1/convert。JWT 部署中请求头 Authorization 使用 Bearer 加数字平台 JWT。JSON 中的 access_token 为 BIMBase OAuth 返回的令牌原文，不带 Bearer。两个令牌作用不同。
- 导入 [Postman 集合](postman/obv-pcd.postman_collection.json)，设置 base_url、platform_jwt 和 bimbase_access_token。选择 Send and Download 保存为 model.pcd。先检查 HTTP 200，避免把 JSON 报错当作点云。

### 方式 A · 直接传第 3 步 Viewing 响应

将第 3.1 步返回的完整 JSON 对象放入 viewing。下面保留了样本所需字段。

```json
{
  "access_token": "{{bimbase_access_token}}",
  "viewing": {
    "status": "success",
    "urn": "urn:bimbox.object:translation_result_v2/QnpMM4LHqef2RhnoBoby0B",
    "children": [
      {
        "type": "folder",
        "children": [
          {
            "type": "geometry",
            "role": "3d",
            "children": [
              {
                "type": "resource",
                "role": "graphics",
                "urn": "$file$/b7e0c049-13ba-558e-be27-d3d17550e23b/manifest.json"
              }
            ]
          }
        ]
      }
    ]
  },
  "resolution_m": 0.05
}
```

服务递归找三维视图下的 graphics 清单，用顶层 urn 展开 $file$。多个三维清单时由调用方用方式 B 指定目标。资源 URN 按 UTF-8 转 Base64URL 并移除末尾等号，请求 GET /bimserver/viewing/v3/items/{encodedUrn}?objectKeyEncoding=base64。只读取需要的几何和 JSON，不取纹理。

### 方式 B · 已得到第 3.2 步清单 URN

```json
{
  "access_token": "{{bimbase_access_token}}",
  "manifest_urn": "urn:bimbox.object:translation_result_v2/QnpMM4LHqef2RhnoBoby0B/b7e0c049-13ba-558e-be27-d3d17550e23b/manifest.json",
  "resolution_m": 0.05
}
```

manifest_urn 必须包含三维视图目录和 manifest.json，不能仅传 ExternalId 或原始 RVT FileUrn。与 viewing 二选一。

### 方式 C · 上传完整 ZIP

```sh
curl --fail-with-body -H "Authorization: Bearer $PLATFORM_JWT" \
  -F 'file=@HNLBZF-S-F3-LOD.zip' -F 'resolution_m=0.05' \
  "$BASE_URL/api/obv-pcd/v1/convert" -o model.pcd
```

也可用 application/zip 原始请求体，使用默认步长。ZIP 应包含唯一 manifest.json，可位于一层或多层目录中。读取 ZIP 时不落盘。

### 输出与错误

HTTP 200，Content-Type 为 application/octet-stream。PCD v0.7，字段 x y z，float32 小端，每点 12 字节，HEIGHT 1。响应头 X-PCD-Points、X-PCD-B3dm-Faces、X-PCD-I3dm-Faces、X-PCD-Instances 提供统计。HTTP 415 表示请求格式不支持，422 表示模型、参数或资源限制问题，429 表示忙或限流，502 表示上游未配置或请求失败，含上游 401 等状态。网关认证失败和上游认证失败需分开排查。

## 支持范围

- Z 向上、单位米的 OBV rvt-lod 模型。递归处理外部 tileset、REPLACE 和 ADD，继承 refine，缺省 REPLACE。忽略最外层地理变换，应用下级矩阵、RTC_CENTER、实例和 glTF 节点变换。不添加 basePoint，不变换到机器人 Map。
- 读取 gzip 或原始 B3DM、I3DM，要求内嵌 GLB 2.0 和 Draco 三角面。支持浮点 POSITION、NORMAL_RIGHT、NORMAL_UP、SCALE、SCALE_NON_UNIFORM。暂不支持量化实例、外部 GLB、非 Draco 网格和多 content 分片。
- 对三角面做主轴投影网格采样，体素四舍六入、半值取偶，每格保留首个点。步长 0.005 至 1 米。小于网格间距的细小构件可能没有采样点。网关请求上限 32 MiB，JSON 上限 4 MiB，最多 2048 个资源、512 MiB 累计解压数据、500 万三角面、600 万点。超限可加大步长或拆分楼层。
- 对照样本 HNLBZF-S-F3-LOD.zip 得到 5219 + 182 个三角面，13 个实例，1142626 点。参考点云体素集合一致，不约定点序。

## 离线运行与验证

在服务目录构建镜像并挂载可由 UID 10001 写入的输出目录。命令行最后一个参数是步长。

```sh
docker build -t obv-pcd:platform -f Dockerfile ../..
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/data" obv-pcd:platform \
  /data/HNLBZF-S-F3-LOD.zip /data/model.pcd 0.05
```

集成测试仅用于隔离环境。用 python3 tests/bimstub.py HNLBZF-S-F3-LOD.zip 启动模拟上游，将 BIMBASE_URL 指向该测试服务的 9800 端口。指定 PCD_TEST_URL 为网关下的完整服务前缀（含 /api/obv-pcd），OBV_ACCESS_TOKEN 为测试 JWT。运行 python3 tests/smoke.py HNLBZF-S-F3-LOD.zip model.pcd，校验四种输入、输出字节和错误分支。不得将测试令牌发到真实上游。
