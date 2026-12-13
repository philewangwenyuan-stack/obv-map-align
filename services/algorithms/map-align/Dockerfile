FROM debian:bookworm-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates cmake g++ make libopencv-dev libyaml-cpp-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY algorithms/map-align/CMakeLists.txt ./
COPY algorithms/map-align/solver/src/ ./solver/src/
RUN cmake -S . -B /build -DCMAKE_BUILD_TYPE=Release \
    && cmake --build /build --parallel

FROM rust:1.88-slim-bookworm AS rust-build
COPY runtime/ /src/runtime/
WORKDIR /src/algorithms/map-align/http
COPY algorithms/map-align/http/ ./
COPY algorithms/map-align/docs/openapi.yaml ../docs/openapi.yaml
RUN cargo test --locked --release && cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      curl libopencv-core406 libopencv-imgproc406 libopencv-imgcodecs406 libyaml-cpp0.7 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /opt/obv
COPY --from=build /build/obv-map-align /usr/local/bin/obv-map-align
COPY --from=rust-build /src/algorithms/map-align/http/target/release/obv-http /usr/local/bin/obv-http
USER 10001:10001
RUN obv-map-align --help >/dev/null && obv-http --help >/dev/null
EXPOSE 8765
HEALTHCHECK --interval=30s --timeout=4s --retries=5 \
    CMD ["curl", "--fail", "--silent", "--show-error", "--max-time", "3", "http://127.0.0.1:8765/health"]
ENTRYPOINT ["obv-http", "--binary", "/usr/local/bin/obv-map-align"]
CMD ["--bind", "0.0.0.0", "--port", "8765"]
