FROM rust:1.88-slim-bookworm AS rust-build
COPY runtime/ /src/runtime/
WORKDIR /src/algorithms/obv-pcd/http
COPY algorithms/obv-pcd/http/ ./
RUN cargo test --locked --release && cargo build --locked --release

FROM debian:bookworm-slim AS deps
RUN apt-get update && apt-get install -y --no-install-recommends \
    g++ pkg-config libdraco-dev libeigen3-dev libzip-dev libcurl4-openssl-dev nlohmann-json3-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src

FROM deps AS build
COPY algorithms/obv-pcd/src/ ./
RUN g++ -std=c++20 -O2 -Wall -Wextra -I/usr/include/eigen3 main.cpp -o /obv-pcd -ldraco -lzip -lcurl -lz

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl libdraco7 libzip4 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /obv-pcd /usr/local/bin/
COPY --from=rust-build /src/algorithms/obv-pcd/http/target/release/bim-http /usr/local/bin/
USER 10001:10001
EXPOSE 8080
HEALTHCHECK --interval=20s --timeout=4s CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["bim-http"]
