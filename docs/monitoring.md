# 可视化监控

## 部署与升级

在 Linux 或 WSL 项目根目录执行。先按 [平台启动说明](../README.md) 准备 API Key。已启用数字平台 JWT 时，保持下方 COMPOSE_FILE 设置和原有密钥文件。仅启用 API Key 的环境省略第一行。升级前备份命名卷和配置，安排网关重启窗口。

```sh
export COMPOSE_FILE=compose.yaml:compose.jwt.yaml
if [ ! -f secrets/grafana-password ]; then
  (umask 077; set -C; openssl rand -hex 32 > secrets/grafana-password)
  sudo chown 472 secrets/grafana-password
fi
docker compose --profile monitoring config --quiet
docker compose --profile monitoring up -d --build
docker compose --profile monitoring restart gateway prometheus grafana
docker compose run --rm --no-deps sync
docker compose --profile monitoring ps -a
```

首次安装可省略 restart。网关重启后等到 healthy 再同步。Grafana 登录地址为 [本机 3000](http://127.0.0.1:3000)，首次账号 admin，初始密码在 secrets/grafana-password，可通过 OBV_GRAFANA_PASSWORD_PATH 指向已有文件。已有 grafana-data 卷保留原密码。远程操作建议使用 SSH 本地转发，例如 ssh -L 3000:127.0.0.1:3000 user@server。仅网关和本地 Grafana 发布端口。采集间隔 10 秒，仪表盘 15 秒刷新。等候至少两次采集后可运行 python3 tests/verify_monitoring.py，需要可读取当前 Grafana 管理密码的账户。

| 仪表盘 | 内容 |
|---|---|
| [API 总览](http://127.0.0.1:3000/d/obv-overview) | 每条入口探测、服务健康、选定时段调用次数、进程累计、QPS、成功与错误率、平均及 P50/P95/P99 |
| [网关与鉴权](http://127.0.0.1:3000/d/obv-gateway) | 路由、状态码、401、403、429、5xx、连接和流量 |
| [配准业务](http://127.0.0.1:3000/d/obv-align) | 通过、需复核、无匹配、放置、缓存、忙碌 Worker、队列和耗时 |
| [主机与容器](http://127.0.0.1:3000/d/obv-system) | 采集状态、CPU、内存、磁盘空间和读写、网络吞吐、容器核数和工作集 |

## 指标口径

- Blackbox 分别探测两个网关健康地址和内部服务健康地址，要求 200 且状态 ok。六条业务入口使用无凭据 POST，预期 401。它只能验证路由和鉴权入口，需结合服务健康和真实成功率判断。定时探测不会上传地图或执行求解。需要端到端验收时用 tests/verify_routes.py 和已知样本。新增入口在 monitoring/prometheus/prometheus.yml 追加探测目标，按方法与预期状态码增加 blackbox 模块。不要对有写入副作用的接口发送真实操作。
- APISIX 按请求方法与路径模板聚合，旧路径单列。成功包含 101、2xx、3xx，错误包含 4xx、5xx。仅统计匹配到开启 Prometheus 插件的路由，未匹配请求和进入插件前的拒绝需查审计日志。探测以专用 User-Agent 标识并从请求统计排除，不能用此标签做结算或安全审计。WebSocket 在连接关闭后记一笔，耗时包含连接存续时间。
- 时段计数按 Prometheus increase 估算，首个采样前的调用可能遗漏，低频接口可参考进程累计。分位数按延迟直方图估算。没有流量时比率和耗时留空。业务需复核可能仍为 HTTP 200。求解耗时从 Rust 与 C++ Worker 通信开始到返回，含 IPC 和异常退出，不含上传。瞬时队列与忙碌数可能漏掉短任务。
- node-exporter 和 cAdvisor 需要只读主机挂载及 Linux cgroup 可见性，按受信组件管理。主机网络取根 cgroup，容器按 Docker 或 containerd 的 cgroup ID 区分，无需挂载 Docker socket。WSL 中主机指标对应 Linux 虚拟机。其他 cgroup 布局需调整 system.json 的过滤条件。监控组件在独立内网可直接访问服务指标，限制加入该网络的容器。监控异常不要开放内部端口，先查看 docker compose --profile monitoring logs。

## 算法任务与调度

访问 Grafana 的 `/d/obv-tasks`。面板展示三种算法的排队、运行、存活 Worker 与配置上限、预留线程和内存、完成与失败、调度拒绝、平均等待及执行时间。监控读取内部 /metrics，使用 algorithm 标签，任务 ID 和用户身份不进入指标。完成量包括正常返回的需复核结果。实际容器资源消耗看 cAdvisor。详见[调度接口](algorithm-runtime.md)。
