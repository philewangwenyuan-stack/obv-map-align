[C++20 和 Rust 算法开发框架、配额和异步接口](algorithm-runtime.md)

# 服务接入与验证

APISIX 对外提供统一入口。注册一个服务需要 HTTP 上游和清单。算法实现可用任意语言。地图服务继续使用原有 POST 清单，无需修改调用方。

## 注册

1. 在 services/algorithms 下创建独立服务目录，提供 Dockerfile、健康检查、接口契约、资源预算和测试。已有内部服务也可以直接使用网关可达的 DNS 地址。
2. 将服务加入 compose.yaml 的 algorithms 内网，避免发布宿主端口。提供无副作用的 GET /health，返回 200 和 {"status":"ok"}。仅公开最少的健康信息。
3. 将 [示例清单](../examples/jobs.json) 复制至 gateway/apisix/services/jobs.json，设置真实目标、限流参数和授权名单。示例没有随平台注册。
4. 沿用现有鉴权配置，执行以下命令。生产环境将示例 jobs 替换为实际服务名。

```sh
docker compose up -d --build jobs
docker compose run --rm --no-deps sync
```

| 外部接口示例 | 上游收到 | 用途 |
|---|---|---|
| GET /api/jobs/v1/jobs?page=3 | /v1/jobs?page=3 | 分页 |
| POST /api/jobs/v1/jobs | /v1/jobs | 创建 |
| GET /api/jobs/v1/jobs/42 | /v1/jobs/42 | 查询 |
| PUT /api/jobs/v1/jobs/42 | /v1/jobs/42 | 更新 |
| DELETE /api/jobs/v1/jobs/42 | /v1/jobs/42 | 删除 |
| GET /api/jobs/v1/jobs/42/events | /v1/jobs/42/events | WebSocket Upgrade |

name 使用小写字母开头，允许数字和短横线。target 为内部主机和端口。paths 旧格式默认 POST，仅 map-align 可声明 legacy。新格式 routes 数组每组指定唯一 id、methods 和 paths，不能同时使用顶层 paths。路径以 / 开始，:id 匹配单段。避免重叠模板。每组方法作用于组内全部路径。websocket 仅用于 GET，后端负责校验握手并实现消息协议。网关按路由分配 rate、burst 和 concurrency，timeout 为上游读取超时秒数。长连接要配置心跳、连接上限和断线重连。

## 客户端与鉴权

```sh
curl -H "X-API-Key: $OBV_API_KEY" 'http://127.0.0.1:8765/api/jobs/v1/jobs?page=3'
curl -X PUT -H "Authorization: Bearer $OBV_ACCESS_TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"floor-1"}' http://127.0.0.1:8765/api/jobs/v1/jobs/42
```

clients 只控制 API Key，["*"] 放行所有已注册客户端。digital_jwt 需配合 [JWT 覆盖文件](digital-jwt.md)，OBV_JWT_PERMISSION 是网关共用权限。各服务负责资源归属、租户、操作权限和长连接过期策略。公开健康检查不依赖业务凭据。禁止在 URL 中传凭据。

Postman 新建 WebSocket 请求，地址 ws://127.0.0.1:8765/api/jobs/v1/jobs/42/events。在 Headers 中添加 X-API-Key 或 Authorization 的 Bearer 值，点击 Connect，应返回 101。公网入口用 WSS，前置代理需支持 Upgrade。浏览器原生 WebSocket 无法自定义这两个请求头，可由受信后端代连。平台未提供浏览器票据接口。

## 测试与回滚

仅在隔离环境中把 tests/echo.py 用 Python 3 容器作为名为 jobs 的临时服务运行，网络为 algorithms，容器端口 8080。加载示例清单后设置 OBV_API_KEY 或 OBV_ACCESS_TOKEN，运行 python3 tests/verify_jobs.py。它会发送写操作和删除请求，只可指向测试桩。验证方法限制、参数、凭证移除、401、101 和帧回传。撤下示例清单后重新同步并停止测试桩。清单同步会清理撤下的受管路由，回滚需恢复原清单再执行 sync。同步非事务性，变更前应在隔离环境验证。

新增服务还需按 [监控接入](monitoring.md) 配置主动探测。网关请求指标自动按方法与路径模板聚合。
