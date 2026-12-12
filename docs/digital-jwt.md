# 复用数字平台的 Access Token

在平台根目录执行。默认 Compose 仅启用 API Key。叠加 compose.jwt.yaml 后，标有 digital_jwt 的服务同时接受 Bearer Token。当前只有 map-align 开启，包含旧路径。

## 部署

1. 在数字平台和算法网关协调轮换 HS256 密钥。通过受控的密钥管理渠道把新密钥写入部署机 secrets/digital-jwt-key，UTF-8 单行原文，至少 32 字节，去掉文件末尾换行。也可以设置 OBV_JWT_KEY_PATH 指向受保护的文件。网关镜像使用 UID 636，在 Linux 上要允许该用户读取。先确认数字平台使用 UTF-8 原文字节签名，若使用 Base64 解码后的字节，需调整读取方式。
2. 按 [平台说明](../README.md) 准备原有 API Key 文件。客户端调用时二选一。Token 的签发、刷新由数字平台负责。
3. 启用下列部署配置。仅在已确认权限字段时设置权限项。

```sh
sudo chown 636 secrets/digital-jwt-key
sudo chmod 400 secrets/digital-jwt-key
export COMPOSE_FILE=compose.yaml:compose.jwt.yaml
docker compose up -d --build
docker compose logs sync
```

Linux 和 WSL 的 COMPOSE_FILE 用冒号分隔。后续更新和同步继续使用同一组 Compose 文件。更换文件后重建 gateway 和 sync 容器，使所有网关进程重新加载密钥。关闭 JWT 时使用基础 compose.yaml 重建网关并运行 sync 清理 JWT 路由。

## 校验和授权

- 固定校验 HS256，iss 必须等于 https://ccnetcore.com，aud 必须等于该值或数组中包含该值。exp 必填，nbf 存在时必须已生效。时间按 Unix 秒检查，以实际 Token 声明为准。ExpiresMinuteTime 若确实以分钟计算，86400 分钟是 60 天。
- 默认识别 sub、http://schemas.xmlsoap.org/ws/2005/05/identity/claims/nameidentifier 或 nameid。OBV_JWT_SUBJECT 可指定一个实际声明名，例如 UserId。用户标识支持常见 UUID、整数、邮箱等 ASCII 标识。缺失、无效或双凭证均返回 401。
- 默认只验证登录身份。启用 JWT 后，符合要求的数字平台用户均可使用地图接口。若需要细分权限，设置 OBV_JWT_PERMISSION，例如 map.align，要求 permissions 字符串或数组包含该值，否则返回 403。API Key 仍独立使用服务清单的 clients。用户权限、租户归属和在线注销状态不会从数字平台实时查询。
- JWT 调用按已验证用户标识限流，API Key 调用按 Consumer 限流，两类路由分别计算并发。网关移除 Authorization 和客户端传入的租户标识，将可信用户标识写入 X-User-Id。审计中的用户前缀为 jwt:。密钥仅挂载到网关。
- 只在可信网络使用本地 HTTP。跨主机使用 HTTPS。持有对称密钥的网关具有签名能力，应限制密钥读取权限。

## Postman

在 Authorization 中选择 Bearer Token，填数字平台登录返回的 Access Token 原文。删除 X-API-Key。对 /api/map-align/v2/align 继续使用 [文件上传参数](../services/algorithms/map-align/docs/API.md)。例如请求头如下。

```http
Authorization: Bearer <access_token>
```

在部署机通过以下命令验证新旧路径。OBV_ACCESS_TOKEN 由调用方从当前登录会话安全注入，使用前清除 OBV_API_KEY。

```sh
unset OBV_API_KEY
python3 tests/verify_routes.py align-request.original-pgm.json
```
