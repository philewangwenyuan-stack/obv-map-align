# 平台运维

## 鉴权、授权和限流

每行密钥采用 `客户端ID 64位小写十六进制随机密钥`，ID 由英文字母、数字、下划线或短横线组成，最多 64 个字符。请求头为 `X-API-Key`。不支持查询串传密钥。密钥文件默认 `secrets/api-keys`，可用 OBV_KEYS_PATH 指向部署机已有文件。每个 ID 对应一个 APISIX Consumer，可并存多个凭证。

在 [服务清单](../gateway/apisix/services/map-align.json) 中，clients 设为 ["*"] 表示允许配置文件中的全部调用方，适配原网关。需要隔离权限时改为明确的 ID 列表，如 ["obv-backend"]。服务内的用户和地图归属权限由各业务系统管理。

轮换时先为同一个 ID 添加新的一行，运行下列命令并测试新密钥。客户端切换后删除旧行，再执行一次。同步负责管理独占的 `obv-` 路由和上游，以及带 `owner=obv` 的消费者。同步会清理撤下的受管资源。禁止其他管理员在这些命名空间创建资源。空密钥文件会被拒绝。同步失败时排查配置并重新运行，检查每个入口和被撤销的密钥，避免部分更新持续生效。

```sh
docker compose run --rm --no-deps sync
docker compose logs --tail 100 gateway
```

APISIX 通过 Redis 对每个调用方实施每秒 2 次、突发 4 次的限流。地图配准所有路径共用一条业务路由，每个网关实例最多 16 个并发业务请求。网关另按来源 IP 对 POST 请求限制每秒 10 次、突发 20 次。超限返回 429，客户端应退避。上游有反向代理时来源 IP 为该代理。审计日志包含请求 ID、来源、调用方、请求路径、状态、耗时、请求大小、缓存与业务结果，保留 5 份 10 MiB 的 Docker 日志。查询串和请求正文不写入访问审计。网关基础配置变更后运行 `docker compose up -d --force-recreate gateway sync`。

## 接入下一个算法

1. 在 services 下加入服务、独立 Dockerfile 和接口说明，配置内部健康检查。
2. 在 compose.yaml 中将服务连接到 algorithms 网络，仅使用内部端口。按服务独立设置超时、CPU、并发和内存。
3. 复制 gateway/apisix/services/map-align.json，设置唯一 name、target、paths、health、clients、rate、burst、concurrency、timeout。name 使用小写字母起始，可含数字和连字符，避免 -health 后缀。新服务设置 legacy 为 false。paths 仅填具体 POST 路径，health 为 GET 路径。
4. 运行 `docker compose up -d --build 服务名` 和 `docker compose run --rm --no-deps sync`。网关把 /api/服务名 下的接口转发到服务内部路径。检查有权限、无权限、异常输入和限流场景。

## 可选监控

在 Linux 上为 Grafana 容器用户准备独立密码。首次启动时执行，已有密码文件时直接复用。也可通过 OBV_GRAFANA_PASSWORD_PATH 指定该容器用户可读的文件。

```sh
(umask 077; set -C; openssl rand -hex 32 > secrets/grafana-password)
sudo chown 472 secrets/grafana-password
docker compose --profile monitoring up -d
```

本机打开 http://127.0.0.1:3000，使用 admin 和首次初始化密码登录。在 Explore 选择 OBV Prometheus，查询 `up{job="apisix"}` 或 `sum by (route,code) (rate(apisix_http_status[5m]))`。Prometheus 通过 metrics 网络抓取 APISIX 的 9091 端口。

## 部署边界

当前 Compose 是单机部署。etcd、Redis 和网关均为单实例。etcd 保存认证凭证，admin 卷保存随机管理密钥，应限制 Docker 管理权限并保护快照。control 网络仅供受信管理组件使用。不要发布 etcd、Redis、Admin API 和算法端口。高可用部署需另行安排多节点 etcd、Redis 故障转移、网关多副本及上游 TLS 入口。升级前备份密钥、etcd 和服务配置。

默认一个 Worker、每个 Worker 8 个求解线程。每个 Worker 独立缓存最近的参考图。增大 OBV_WORKERS 时按并发估算常驻内存、临时存储和 CPU 配额。
