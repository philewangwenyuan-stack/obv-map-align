# HDM算法平台统一文件中心

所有路径相对同源 HTTPS 的 `/api/v1`。使用数字平台的 Bearer JWT。文件中心规范可登录后从 `GET /api/v1/projects/openapi.json` 获取，亦可查看[仓库中的 OpenAPI 3.1](../services/platform/unified-api/src/center.json)。现有 Scalar 算法目录继续使用原规范。

## 上传与续传

1. `POST /projects`，JSON 示例为 `{"name":"试验楼"}`。保存响应的 `data.id`。创建人自动成为负责人，每个身份最多创建 32 个项目。已有项目用 `GET /projects` 查询。
2. `POST /projects/{project}/files` 登记文件，传 `name`、`size`（准确字节数）和 `sha256`（原始文件的小写 64 位十六进制摘要）。文件名不要带路径。响应中的 `data.id` 是永久文件 UUID，同时用于续传。保留该 ID，重复登记会创建新文件。若响应丢失，先从项目文件列表核对上传者、大小及摘要。
3. `PUT /files/{file}/parts/{number}` 直接发送二进制内容，类型为 `application/octet-stream`，请求头 `X-Part-SHA256` 为本片摘要。编号从 1 开始，除末片外每片 8,388,608 字节。允许乱序。同一编号只接受一个摘要，重试相同内容返回 `replayed=true`。建议同时最多上传两片。单文件 1 字节至 64 GiB，最多 8,192 片，每项目 100 GiB、10,000 个文件，未完成上传也占配额。
4. `GET /files/{file}` 查询 `part_size`、`part_count` 和 `uploaded`。断线或令牌过期后，用原身份重新查询，只发送缺少的编号。不可直接用已上传数量推断下一个分片。
5. `POST /files/{file}/complete` 无需请求体。后台从 RustFS 逐片读取，校验各片及整个文件。轮询文件详情，建议从 1 秒渐增至 10 秒。重复提交已进入验证或已就绪的文件不会生成新版本。
6. `GET /files/{file}/content` 流式下载完整文件，或 `GET /files/{file}/parts/{number}` 下载指定分片。用下载字节数和完整 SHA-256 校验结果。存储层按不可变分片保存，不依赖 S3 分片 ETag，也不把整个文件装入内存。
7. `DELETE /files/{file}` 取消未完成上传，或将无引用的就绪文件移入回收站。只有物理清理完成、文件从列表消失后才能删除空项目。整文件校验中断后会在租约到期后重新开始。

[Python 客户端](../deploy/hdm_files.py) 使用标准库，从环境读取 HTTPS 站点根地址 `REG_HOST` 和令牌 `OBV_ACCESS_TOKEN`。子命令包括 `create`（项目名）、`upload`（项目 UUID、本地文件路径，可加 `--resume` 和文件 UUID）、`download`（文件 UUID、新目标路径）。文件操作使用 `status`、`remove`、`restore` 和文件 UUID。负责人使用 `retire` 或 `purge` 时还须用 `--confirm` 指定已复核的 `status` JSON 文件，客户端会匹配文件 ID。首次上传打印文件 ID，重试前先核对本地文件和服务器摘要。不要把令牌写进命令或上传清单。

## 权限

| 角色 | 项目和成员 | 文件 |
|---|---|---|
| owner | 管理成员、删除空项目，不允许自降级 | 读取所有就绪文件，上传自己的文件，删除任意项目文件 |
| editor | 查看所属项目 | 读项目文件，上传、续传和删除自己的文件 |
| viewer | 查看所属项目 | 仅查看文件目录、元数据和下载就绪内容 |

负责人通过 `GET /projects/{project}/members` 查询成员，最多 256 人。使用 `PUT /projects/{project}/members/{user}` 设置 `{"role":"viewer"}` 或 `{"role":"editor"}`。路径参数 user 使用数字平台用户标识，不带返回值中的 `jwt:` 前缀。通过 `DELETE /projects/{project}/members/{user}` 撤销权限。只有原上传人且当前仍有写权限时才能续传和提交校验。其他项目的成员即使知道文件 ID 也不能访问。

`GET /projects/{project}/files` 列出项目文件。项目列表和文件列表均以 `offset` 分页，每页最多 100 条。负责人通过 `DELETE /projects/{project}` 删除空项目。项目成员由本平台单独管理，未自动同步外部组织关系。

## 状态与异常

- `uploading` 可补传，`verifying` 正在核验，`ready` 可下载，`failed` 表示摘要不一致，`deleting` 等待清理。校验失败需取消后重新登记。
- 401 重新登录，403 当前角色权限不足，404 不存在或非成员。撤权后新请求会被拒绝，完整下载每读取新片都会复核权限。
- 409 检查已传片号、文件状态、配额和项目是否为空。413 检查分片大小，422 检查分片摘要或请求字段。429 和临时 5xx 应退避重试。不要盲目重放项目或文件创建请求。
- 六个算法均可通过 [V2 持久任务](tasks-v2.md)使用文件 ID。V1 内存任务未登记持久引用，删除前另行核实。

## 引用保护和回收站

`GET /files/{file}` 返回 `references`，其中 active 表示排队或运行中的输入引用，inputs、outputs、versions 分别统计任务输入、成果和数据集版本。普通删除有引用的就绪文件返回 409。活动输入连项目负责人也不能退役。

| 操作 | 条件与结果 |
|---|---|
| POST `/files/{file}/restore` | 负责人或上传该文件的编辑者恢复到回收前状态。进入 deleting 后不可恢复 |
| POST `/files/{file}/retire` | 仅负责人可确认退役仍有历史引用的就绪文件。保留任务摘要与版本记录，文件不可用时不能重试 |
| POST `/files/{file}/purge` | 仅负责人可提前永久清理 trashed 文件。请求成功后异步删除，不可撤销 |

退役和提前清理仅提交最新详情中的 `sha256` 与完整 `references` 两个字段。摘要或计数变化返回 409，重新读取后由负责人复核。不要自动重放确认。

后台按最近活动和已确认分片时间检查闲置上传。uploading 或 failed 默认闲置 14 天后进入 trashed，显式取消上传直接进入 deleting。回收站仍占配额，默认保留 30 天，预计清理时间见 `purge_at`。分别用 `HDM_UPLOAD_IDLE_DAYS` 与 `HDM_TRASH_DAYS` 配置，范围 1 到 3650 天。

## 发布与回退

[数据层部署说明](hdm-data-access.md)列出了证书、最小权限账号和迁移要求。项目文件与原小文件目录分离，使用截至 0004 的迁移和 RustFS 的 files/projects/ 前缀。部署前先准备匹配的共享镜像、数据网络和凭据。网关必须接入 hdm-front，新建环境由 Compose 加网。既有平台可在线加网，先验证内部 DNS，避免重建原网关。仅在启用数字平台 JWT 的环境启用此模块。

```powershell
docker compose run --rm --no-deps --pull never hdm-migrate
docker compose up -d --no-build --no-deps --pull never hdm-center hdm-center-api
docker compose run --rm --no-deps --pull never sync python -B /gateway/sync.py center
pwsh deploy/verify.ps1
```

专项同步只写文件中心上游及四组 JWT 路由。回退先停用 hdm-files-get-jwt、hdm-files-post-jwt、hdm-files-put-jwt 和 hdm-files-delete-jwt 四组路由，再停新增实例。保留原任务容器、旧文件服务、数据表与私有桶。若取消整个叠加层，需明确清理这四组路由和 hdm-center-api 上游。普通 obv 前缀的路由回收不处理它们。
