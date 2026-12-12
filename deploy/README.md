# 三服务迁移与验收

内网服务器需要 Docker Engine（Linux 容器）、Compose 2.24.4 或更新版本（支持 `!override`）与 CPython 3.9+。公网机只运行 frps。端口规划、防火墙、TLS 和故障处理见[运维手册](../docs/DEPLOYMENT.md)。

1. 备份旧版源码、配置、证书和 etcd、Grafana 等命名卷。升级沿用项目名与原卷。切换期间先暂停旧隧道，避免两个 frpc 抢同一端口。不要执行 `down -v`。
2. 用 Git 管理源码。通过加密通道单独迁移 `.env`、`secrets/{api-keys,digital-jwt-key,grafana-password}` 和 `secrets/tls/{fullchain.pem,privkey.pem}`。限制读取权限并确认容器用户可读对应文件。不要打包工作区、备份或原始压缩包。已有部署不要重新生成密钥。
3. 独立新环境可以用 PowerShell 7 运行 `pwsh deploy/generate-secrets.ps1 -Domain <域名> -FrpServer <公网IP>`，或按 `.env.example` 手动配置。对接已有数字平台时必须换成平台签发端对应的 JWT 密钥。另行安装域名证书和私钥。公网机按手册安装 frps，令牌与内网一致。保留 COMPOSE_PATH_SEPARATOR 和三个 Compose 文件的顺序。
4. 核对控制端口 7001、公网端口 8443、OBV_FRP_REMOTE_PORT、OBV_PUBLIC_PORT 和 OBV_WATCH_URL。Caddy 容器内部用 443。监控默认启用。旧配置网关与 Grafana 可能监听所有网卡，按需改为 127.0.0.1 或限制防火墙。需要 BIMBase Viewing 时填 BIMBASE_URL（不含 /bimserver）。
5. 在仓库根目录运行以下命令。预检使用 Compose 合并后的实际配置，不要把完整 config 输出发到日志或工单。

```sh
python3 tests/test_sync.py
python3 deploy/rollout.py
python3 deploy/rollout.py --apply
```

部署命令构建镜像并启动服务。Caddy 等待路由同步成功。随后检查内网与公网的三条健康路由和四条未授权请求。公网检查依赖 DNS、可信证书及隧道回连。失败后查看 `docker compose ps -a` 和 `docker compose logs --tail 80 sync gateway caddy frpc`。改了挂载的网关代码或证书后需重启对应容器并重跑同步。

这些检查不包含带有效 JWT 的业务请求。切流前用测试账号按[地图配准](../services/algorithms/map-align/docs/API.md)、[点云转换](../services/algorithms/obv-pcd/README.md)、[点云配准](../services/algorithms/point-cloud-registration/README.md)验证实际输入、提交任务、查询状态及下载结果。若失败，停止新隧道，恢复旧版本、对应配置和必要的卷备份，启动旧栈并复查健康与鉴权。
