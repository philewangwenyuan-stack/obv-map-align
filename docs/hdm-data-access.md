# HDM算法平台数据服务接入

[统一文件中心](file-center.md)已上线，支持项目权限、文件 ID、分片和续传。下文的 8 MiB 单文件限制仅用于兼容内部服务。平台内部文件服务已使用 SQLx 和 RustFS。任务接口仍保留原有行为。

## 文件服务上线与升级

1. 先按下文配置数据出口及证书。在已启用 PostGIS 的业务库中用管理员创建两个独立登录角色 `hdm_migrator` 和 `hdm_files`，仅前者拥有私有模式 `hdm`。撤销 PUBLIC 的模式权限，授予运行角色 USAGE，确保两个角色均无 public 建表权。HBA 在通用规则前仅放行平台实际出口到该库的 hostssl + SCRAM，拒绝这两个角色其余远程连接。无需改原有 `hdm_app`。
2. 建立私有桶 `hdm-artifacts` 和独立用户 `hdm-data`，绑定[对象前缀策略](../services/platform/hdm-data/policy.json)。更换桶名时同步修改策略。读取旧文件依赖原桶名，对已有数据不能直接切桶。
3. 在受限的 secrets 目录分别保管 `hdm-migrator`、`hdm-files` 两个数据库口令、`hdm-s3` 存储密钥和 `hdm-token` 随机服务令牌。四者独立，只读挂载。将 [compose.files.yaml](../compose.files.yaml) 放在 compose.hdm.yaml 之后。镜像分别由 [hdm-data](../services/platform/hdm-data/Dockerfile) 和 [unified-api](../services/platform/unified-api/Dockerfile) 构建，迁移与运行必须使用同一版数据镜像。
4. 预置镜像后按顺序运行下列命令。迁移工具使用模式内的 `_sqlx_migrations` 和 SQLx 锁，首次上线重复执行，确认版本只登记一次。当前是前向迁移，失败先查锁、校验和及日志，不能删除版本记录强行重跑。保留旧镜像并在破坏性迁移前完成备份和恢复演练。

```powershell
docker compose run --rm --no-deps --pull never hdm-migrate
docker compose up -d --no-deps --no-build --pull never hdm-files
docker compose run --rm --no-deps --pull never hdm-check
pwsh deploy/verify.ps1
```

检查作业以统一 API 的 `--verify-files` 模式执行合成文件上传、读取、比对和清理。仅重建文件服务不会替换平台 API。回退时先停止新的文件请求，恢复兼容镜像，保留数据库模式、对象、密钥和版本记录。禁止删除整桶或清空业务库。

### 兼容小文件服务的内部契约

仅供受信任的服务使用。除 GET /health 外，必须携带服务 Bearer 和可信的 X-HDM-Owner，禁止转发用户 Bearer。健康检查验证数据库目录可读，存储写入须另跑检查作业。

| 操作 | 行为 |
|---|---|
| POST /v1/files | 二进制请求体，1 字节至 8 MiB。成功返回 201，含 id、size 和 sha256 |
| GET /v1/files/{id} | 仅同一归属可读，返回 200 与校验后的二进制内容 |
| DELETE /v1/files/{id} | 进入 deleting 后删除对象，再移除目录行，成功返回 204。中断可重试 |

缺少认证返回 401，空文件 400，过大 413，跨用户或不存在 404，并发超限 429。对象写入后先 HEAD 再完整回读比对 SHA-256，只有 ready 行可读。存储或数据库异常返回 502，超时 504。失败可能留下 pending 或 deleting 记录，须人工核对对象与目录后处理。尚无自动清理和上传幂等键。

## 本次验证

版本 1 和 2 已重复执行，每版仅有一条成功记录。验证了 TLS 1.3、PostGIS、明文拒绝、运行角色无建表权、S3 前缀外读取及管理操作拒绝、文件服务重启后按 ID 读取和删除。统一 API 的校验实例与在线进程分离，现网任务没有自动写入文件服务。

## 2026-12-18 部署核验

- 在线接入 `hdm-data`，统一 API 没有默认出口。共享其网络命名空间的客户端容器只能通过专用代理访问这两个目标。直连数据主机失败，代理拒绝控制台端口。
- PostgreSQL 18 客户端使用 verify-full 和强制 SCRAM 通道绑定，在只读事务中验证 PostGIS 三维距离。S3 签名探针完成列桶、上传、元数据、内容比对、删除和删除后 404 检查。凭据未写入常驻容器。
- 两端均通过 OpenSSL 3 的 TLS 1.3 证书及主机名校验。错误名称均被拒绝。旧 WSL OpenSSL 1.1 的默认链验证仍不兼容。现网两服务共用同一张自签证书；换证前先分发双信任包，再依次切换独立签发的服务证书。不要把当前证书当作通用系统根。

## 已部署的受控出口

在三个基础文件后追加 [compose.hdm.yaml](../compose.hdm.yaml)。选择未占用的内部子网和其中一个固定代理地址，配置见 [.env.example](../.env.example)。`HDM_PG_HOST` 与 `HDM_S3_HOST` 为证书 SAN 中的内部 DNS 别名。将核验过指纹的公开证书放在 `secrets/hdm-trust/ca.crt`。现有 API 在线加网，下一次正常重建才会加载 Compose 中的证书挂载和变量。

1. [固定目标转发器](../local/hdm-data/relay.py)只在内部网络地址上监听两个端口。客户端没有选择目标的协议。转发器不解密流量，出口限制由应用代理执行。它自身的外部网桥不提供防火墙级白名单。
2. 当前 Docker Desktop 的监控网段与机房网段重叠。代理以 `host.docker.internal` 为下一跳，使用两个 `HDM_*_UPSTREAM` 回环端口。[WSL 回环转发](../local/hdm-data/loopback.sh) 仅在 127.0.0.1 监听并连接 `HDM_LAN_TARGET` 的两个服务端口。WSL 启动配置保留原 SSH 启动项，以普通用户运行转发。更换主机或目录时同步调整启动路径。没有路由冲突时，可将 `HDM_DATA_HOST` 配成目标 IPv4，两个上游端口填对应服务端口，跳过回环转发。
3. 主机维护后复验回环、专用网络、TLS 名称、查询与上传，并验证管理端口拒绝。回退时先停止数据访问，断开 API 的专用网络，只移除本次新增的转发服务、网络与启动项，再还原 Compose 文件列表。保留既有服务与命名卷。

## 网络边界与后续规划

保留 Compose 的 `algorithms.internal: true`。现有 `hdm-data` 内部网络由平台 API、文件服务和转发器使用。下表描述后续业务调用方向。新网络不发布宿主端口。

| 调用方 | 内部目标 | 允许的外部目标 |
|---|---|---|
| 统一 API | PostgreSQL 专用 TCP 转发器 | 仅数据库主机的 PostgreSQL 端口，TLS 透传 |
| 统一 API | HDM 文件服务 | 仅 RustFS 的 HTTPS S3 接口，允许必要的 DNS 解析 |

仅转发器额外连接出站网络。文件服务也通过固定转发器访问数据库和 RustFS。转发目标由管理员配置，客户端不能指定。用防火墙或受限出口代理执行目的地址和端口白名单，普通 Docker bridge 本身不能限制出站目的地。禁止将数据库管理员或 RustFS 管理员凭据分发给算法容器。

数据库转发器在内部网络的 DNS 别名须与证书 SAN 中的数据库域名一致。转发器连接真实数据库地址，避免解析回自身。若已有受控防火墙，也可让统一 API 通过仅放行数据库的出站网络直连，省去转发器。

## PostgreSQL 与 PostGIS

1. 在数据库主机核实当前实例、数据卷、配置文件和访问规则文件的实际位置。备份现有配置并保留可用的管理连接。核对业务客户端来源，尤其是容器经 NAT 后数据库实际看到的地址。
2. 为数据库签发带 DNS SAN 的服务器证书。若按 IP 连接，必须包含对应 IP SAN。将证书链与私钥只读挂载到数据库容器。私钥应由数据库进程属主读取，通常使用 0600 权限。不要复制 RustFS 私钥。
3. 在实例配置中设置 `ssl=on`，将 `ssl_cert_file` 和 `ssl_key_file` 指向容器内的证书链、私钥。按部署方式重载配置，新增挂载时保留原卷并在维护窗口重建容器。确认服务端 SSL 已开启。
4. 建立专用库 `hdm_algorithm`，在该库启用 PostGIS。已有维护库中的扩展不会自动出现在新库。分离迁移角色 `hdm_migrator` 和文件服务运行角色 `hdm_files`，运行角色仅授予必要的连接、模式、表和序列权限。
5. 在应用端挂载可信 CA 公钥证书，SQLx 使用 `verify-full` 校验名称和证书链。先验证 TLS 连接，再强制应用使用 TLS。

访问规则示意如下。替换来源占位符，放在可能匹配的宽泛规则之前。只约束平台账号，迁移账号单独限定来源。

```conf
hostssl hdm_algorithm hdm_app <平台实际出口CIDR> scram-sha-256
host    hdm_algorithm hdm_app 0.0.0.0/0 reject
host    hdm_algorithm hdm_app ::/0      reject
```

首条仅放行指定来源的加密连接，后两条拒绝该账号访问该库的其他 TCP 连接。核对规则解析无误后重载，再验证明文连接被拒绝。保留独立管理通道。

## RustFS

规划私有桶为 `hdm-datasets`、`hdm-maps`、`hdm-artifacts` 和 `hdm-temp`。文件服务通过只读 secrets 获取独立身份，限定桶和前缀。端点、区域、寻址方式和 CA 路径作为部署配置注入。宿主机信任 CA 不代表 Linux 容器信任，需在实际客户端使用的 TLS 库中加载 CA。

## 验收与回滚

- 在统一 API 的实际网络内核查数据库会话的 `pg_stat_ssl.ssl`、TLS 版本、当前库与 PostGIS 三维距离。错误域名、不可信 CA、非 TLS 连接必须失败。
- 通过文件服务上传合成对象，核对元数据、下载摘要、越权拒绝和删除。统一 API 只传文件 ID，不接触存储密钥。
- 验证算法容器仍无直接出口，平台仍只发布 HTTPS。排空内存任务后再重建受影响的服务。
- 失败时恢复备份配置和原网络挂载，保留命名卷及现有对象。禁止以禁用客户端证书验证作为回滚方案。

## P0 发布顺序

1. 在文件服务叠加层先构建 hdm-migrate、hdm-tasks、hdm-center-api、point-cloud-deviation，分别生成 hdm-data、hdm-spatial-tasks、hdm-unified-api 和偏差服务镜像。迁移构建使用 migration 配置。空间执行器和任务桥接实例共用 hdm-tasks 的镜像。迁移、文件服务、任务适配器及检测实例复用本地镜像，运行时仍独立。只构建消费这些镜像的服务不会生成新镜像。
2. 备份数据库，核对历史上传的闲置期限和回收策略。暂停新提交，排空旧任务和上传，停旧执行器与清理循环。保留旧镜像和备份。使用 hdm-migrate 独立执行至 0004。旧版任务桥接流程不能代替此次版本切换。
3. 先更新文件后端、统一入口、任务适配器和偏差服务，再启用任务执行器并专项同步文件路由。核验六算法、恢复、撤权和内外网访问后开放提交。失败时保持暂停，核对数据状态再回退，勿直接降级写入已有回收站记录的表。
4. 可选的 hdm-reconcile 只读核对项目分片。按[策略模板](../services/platform/hdm-data/policy.json)授予限定 files/projects/ 前缀的 ListBucket 和对象读取权限。核查缺失或多出的对象时避开正在上传和删除的窗口，不自动删除对象。
