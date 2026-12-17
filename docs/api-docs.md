# 高精数字地图算法服务平台 · API 文档中心

从部署后的网关打开 `/docs`。使用数字平台 JWT 登录，支持直接粘贴令牌或带 Bearer 前缀的值。请通过可信 HTTPS 入口访问。登录页和前端资源无需凭证，OpenAPI 规范、业务操作和任务查询仍由 APISIX 鉴权。

## 查阅与调试

| 功能 | 页面 | OpenAPI 3.1 下载路径 |
|---|---|---|
| 全部可见服务 | /docs | /openapi.json |
| [统一算法与任务](unified-api.md) | /docs/v1 | /api/v1/openapi.json |
| [作业面拆分 V1 / V2](../services/api-docs/src/guides/workface-split.md) | /docs/workface-split | /api/workface-split/openapi.json |
| [工单分配与重调度](../services/api-docs/src/guides/workorder-dispatch.md) | /docs/workorder-dispatch | /api/workorder-dispatch/openapi.json |
| 二维地图配准 | /docs/map-align | /api/map-align/openapi.json |
| BIM 转点云 | /docs/obv-pcd | /api/obv-pcd/openapi.json |
| 三维点云配准 | /docs/point-cloud-registration | /api/point-cloud-registration/openapi.json |

1. 在顶部选择服务。左侧选择操作，查看参数、示例、响应头和错误状态。首次调试可选择二维地图的“根据 SLAM 原点放置地图”，示例是 2×2 栅格。
2. 点击 **Test Request**，检查请求内容后选择 **Send**。请求发往当前网关，会执行真实算法，消耗配额并记录审计。生产环境请用授权测试数据。请求体最大 32 MiB。
3. 统一入口 POST `/api/v1/tasks` 默认异步，按 `data.poll` 查询 `data.task_id` 对应任务。原算法接口异步提交时选填请求头 `Prefer: respond-async`，按 HTTP 202 响应里的 poll 路径和 job_id 查询。点云在排队时 status 仍为 running，需读 stage。详见[任务协议](algorithm-runtime.md)。
4. 点击“下载 OpenAPI JSON”可导入 Postman。下载文件不含当前凭证，servers 使用相对路径 `/`，在 Postman 设置目标网关的协议、域名和端口，并单独配置 Bearer Token。
5. 使用后点击“退出”。令牌只在当前页面使用，关闭 Scalar 授权持久化和遥测。页面退出不会吊销数字平台令牌。复制示例、分享日志或截图前检查是否包含凭证。BIM 请求体中的 access_token 是 BIMBase 的凭证，与平台 JWT 分开使用。

## 作业面拆分版本

在同一页面选择 POST `/api/workface-split/v2/split` 试用自动方向、均衡拆分和隔墙复核。每次最多 4 MiB。V2 必填 `surface_id`、`polygon`、`width_m`、`target_area_m2` 和 `max_area_m2`。有障碍物时须明确提供外扩距离，指定方向时须提供角度。完整规则见[使用指南](../services/api-docs/src/guides/workface-split.md)。

原 POST `/api/workface-split/v1/split` 保留。统一任务默认 1.0.0，显式传 `version` 为 `2.0.0` 才选择 V2。两版共用鉴权和任务查询路径，按响应中的 poll 和 result 取回结果。

## 生成与聚合

- 统一 API 和各算法 Rust 适配层在容器内提供 GET /openapi.json。utoipa 生成路径与数据类型，公共库补充网关前缀、通用任务接口、异步与错误响应。地图的分发器复用原 YAML 描述中的详细字段约束。接口变更仍需同步维护注解、类型和示例。
- [文档聚合服务](../services/api-docs/src/main.rs) 在启动时读取只读的 [服务清单](../gateway/apisix/services)，只收录 openapi 为 true 的条目。聚合请求并发读取可见服务的当前规范，按服务名隔离组件引用。用户令牌不会被聚合器转发到各算法服务。
- 数字平台 JWT 走原有登录和权限校验，展示启用 digital_jwt 的服务。兼容 API Key 的部署按服务 clients 白名单过滤。当前 JWT 权限按平台既有规则执行，未新增逐用户的算法授权表。
- [Scalar 前端](../services/api-docs/web) 由独立镜像提供。构建时获取固定版 @scalar/api-reference 1.88.0，验证 SHA-256，保留 MIT 许可。浏览器只访问同源资源。升级版本需同时更新校验值并回归授权与在线调试。

## 新算法与更新部署

1. 遵循 [AGENTS.md 第 1.2 节](../AGENTS.md)。参考 [BIM 示例](../services/algorithms/obv-pcd/http/src/openapi.rs) 和 [点云示例](../services/algorithms/point-cloud-registration/http/src/openapi.rs)。Rust 端使用 utoipa 的 OpenApi、path、ToSchema 并调用 [公共补全逻辑](../services/runtime/src/openapi.rs)。普通异步接口传入结果描述，自定义查询下载接口自行声明并传 None。
2. 在服务 JSON 清单增加 `"openapi": true`。确保每个路径、方法和路径变量名与网关一致。原有地图根路径作为兼容别名保留，聚合清单使用带 /api 前缀的标准路径。
3. 首次升级前排空现有任务并下载文件，沿用原 Compose 项目和 JWT 覆盖文件。重建部署 map-align、obv-pcd、point-cloud-registration、platform-api 和 api-docs 五个服务。确认 gateway 可用后重新运行 sync 注册文档路由。不要将 api-docs 或算法容器端口直接发布到公网。
4. 后续仅改服务注解时重新构建并部署对应算法服务，重新加载文档即可。新增服务、更新访问清单或切换认证模式后，重启 platform-api、api-docs 并重新执行 sync。
5. 通过网关检查 /docs、/openapi.json 与四个分服务规范。默认完整聚合要求可见服务全部在线。某个服务不通时，聚合请求返回 502，以免下载缺漏的规范。可用分服务 JSON 路径独立排查。401 检查令牌，403 检查权限，404 检查注册及可见性。

## 自动化验收

在隔离部署中设置 REG_HOST 为测试网关地址，OBV_ACCESS_TOKEN 为具备测试权限的短期 JWT。测试使用 Python 标准库。

```sh
python3 -B tests/test_sync.py
python3 -B tests/verify_openapi.py
```

检查注册清单与规范中的路径和方法是否一致、operationId 是否重复、组件引用是否有效、异步示例和附件类型是否符合约定，以及无凭证和无效凭证是否被拒绝。当前基线为 4 个服务、26 个操作，包含 4 个健康接口。发布前还需在浏览器验证服务切换、在线请求、下载与退出。
