#!/bin/bash
set -eu
cd "$(dirname "$0")/../.."
# Read only the numeric relay settings. Never source the deployment environment.
setting() {
    local value
    value=$(sed -n "s/^$1=//p" .env | tr -d '\r')
    [[ "$value" =~ ^[0-9.]+$ ]] || exit 1
    printf '%s' "$value"
}
export HDM_BIND=127.0.0.1
HDM_TARGET=$(setting HDM_LAN_TARGET)
HDM_PG_PORT=$(setting HDM_PG_UPSTREAM)
HDM_S3_PORT=$(setting HDM_S3_UPSTREAM)
HDM_PG_UPSTREAM=$(setting HDM_PG_PORT)
HDM_S3_UPSTREAM=$(setting HDM_S3_PORT)
export HDM_TARGET HDM_PG_PORT HDM_S3_PORT HDM_PG_UPSTREAM HDM_S3_UPSTREAM
exec /usr/bin/python3 -IB local/hdm-data/relay.py
