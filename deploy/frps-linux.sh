#!/usr/bin/env bash
# 在【公网服务器】上部署 frps（Linux）。
#
# 用法：
#   sudo bash frps-linux.sh <TOKEN> [CONTROL_PORT] [HTTPS_PORT]
#
# 示例：
#   sudo bash frps-linux.sh 0123abcd... 7001 8443
#
# 优先使用 Docker；没有 Docker 时退回二进制 + systemd。
set -euo pipefail

TOKEN="${1:?用法: frps-linux.sh <TOKEN> [CONTROL_PORT] [HTTPS_PORT]}"
CONTROL_PORT="${2:-7001}"
HTTPS_PORT="${3:-8443}"
FRP_VERSION="v0.61.1"
CONFIG_DIR="/etc/frp"
CONFIG="${CONFIG_DIR}/frps.toml"

echo "== 写入 ${CONFIG} =="
mkdir -p "${CONFIG_DIR}"
umask 077
touch "${CONFIG}"
chmod 600 "${CONFIG}"
cat > "${CONFIG}" <<EOF
bindPort = ${CONTROL_PORT}

auth.method = "token"
auth.token = "${TOKEN}"

# 只允许本部署需要的端口，防止服务器被当作通用跳板
allowPorts = [{ single = ${HTTPS_PORT} }]

log.to = "console"
log.level = "info"
EOF
cat "${CONFIG}"

echo "== 放行防火墙 =="
if command -v ufw >/dev/null 2>&1; then
  ufw allow "${CONTROL_PORT}/tcp" >/dev/null 2>&1 || true
  ufw allow "${HTTPS_PORT}/tcp" >/dev/null 2>&1 || true
  echo "  ufw 已放行 ${CONTROL_PORT}/tcp ${HTTPS_PORT}/tcp"
elif command -v firewall-cmd >/dev/null 2>&1; then
  firewall-cmd --permanent --add-port="${CONTROL_PORT}/tcp" >/dev/null 2>&1 || true
  firewall-cmd --permanent --add-port="${HTTPS_PORT}/tcp" >/dev/null 2>&1 || true
  firewall-cmd --reload >/dev/null 2>&1 || true
  echo "  firewalld 已放行"
else
  echo "  未检测到 ufw/firewalld，请自行放行 ${CONTROL_PORT} 和 ${HTTPS_PORT}"
fi

if command -v docker >/dev/null 2>&1; then
  echo "== 使用 Docker 启动 frps =="
  IMAGE="fatedier/frps:${FRP_VERSION}"
  docker rm -f frps >/dev/null 2>&1 || true
  if ! docker run -d --name frps --restart unless-stopped \
      -p "${CONTROL_PORT}:${CONTROL_PORT}" -p "${HTTPS_PORT}:${HTTPS_PORT}" \
      -v "${CONFIG}:/etc/frp/frps.toml:ro" "${IMAGE}" -c /etc/frp/frps.toml >/dev/null 2>&1; then
    echo "  官方镜像拉取失败，改用国内镜像源"
    MIRROR="docker.1panel.live/fatedier/frps:${FRP_VERSION}"
    docker pull "${MIRROR}"
    docker tag "${MIRROR}" "${IMAGE}"
    docker run -d --name frps --restart unless-stopped \
      -p "${CONTROL_PORT}:${CONTROL_PORT}" -p "${HTTPS_PORT}:${HTTPS_PORT}" \
      -v "${CONFIG}:/etc/frp/frps.toml:ro" "${IMAGE}" -c /etc/frp/frps.toml
  fi
  sleep 3
  docker ps --filter name=frps --format '  {{.Names}} {{.Status}} {{.Ports}}'
else
  echo "== 未安装 Docker，使用二进制 + systemd =="
  ARCH="$(uname -m)"
  case "${ARCH}" in
    x86_64|amd64) GOARCH=amd64 ;;
    aarch64|arm64) GOARCH=arm64 ;;
    *) echo "不支持的架构: ${ARCH}"; exit 1 ;;
  esac
  URL="https://github.com/fatedier/frp/releases/download/${FRP_VERSION}/frp_${FRP_VERSION#v}_linux_${GOARCH}.tar.gz"
  TMP="$(mktemp -d)"
  if ! curl -fsSL "${URL}" -o "${TMP}/frp.tar.gz"; then
    echo "  GitHub 下载失败，改用代理"
    curl -fsSL "https://ghfast.top/${URL}" -o "${TMP}/frp.tar.gz"
  fi
  tar -xzf "${TMP}/frp.tar.gz" -C "${TMP}"
  install -m 0755 "${TMP}"/frp_*/frps /usr/local/bin/frps
  rm -rf "${TMP}"

  cat > /etc/systemd/system/frps.service <<EOF
[Unit]
Description=frp server
After=network.target

[Service]
Type=simple
ExecStart=/usr/local/bin/frps -c ${CONFIG}
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable --now frps
  systemctl --no-pager --lines=0 status frps || true
fi

echo
echo "== 自检 =="
echo "  监听端口："
ss -lntp 2>/dev/null | grep -E ":(${CONTROL_PORT}|${HTTPS_PORT})\b" || netstat -lntp 2>/dev/null | grep -E ":(${CONTROL_PORT}|${HTTPS_PORT})\b" || echo "    未检测到监听（请检查日志）"
echo
echo "完成。下一步："
echo "  1) 云厂商安全组放行 ${CONTROL_PORT}/tcp 与 ${HTTPS_PORT}/tcp"
echo "  2) DNS 把业务域名解析到本机公网 IP"
echo "  3) 内网 frpc 会自动连上来（日志出现 start proxy success）"