# syntax=docker/dockerfile:1
FROM rust:1.88-slim-bookworm AS build
WORKDIR /src

# 使用国内 crates 镜像加速依赖下载；不影响校验和
COPY cargo-config.toml /usr/local/cargo/config.toml
COPY Cargo.toml ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/tunnel-watch /usr/local/bin/tunnel-watch
# 非 root 运行
USER 65534:65534
ENTRYPOINT ["/usr/local/bin/tunnel-watch"]