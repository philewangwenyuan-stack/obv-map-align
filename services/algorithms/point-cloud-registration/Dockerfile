FROM debian:bookworm-slim AS cppdeps
RUN apt-get update && apt-get install -y --no-install-recommends g++ libeigen3-dev libopencv-core-dev libopencv-imgproc-dev libjsoncpp-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /src
FROM rust:1.88-slim-bookworm AS rust-build
COPY runtime/ /src/runtime/
WORKDIR /src/algorithms/point-cloud-registration/http
COPY algorithms/point-cloud-registration/http/ ./
RUN cargo test --locked --release && cargo build --locked --release

FROM cppdeps AS solver
COPY algorithms/point-cloud-registration/solver/ ./
RUN sh build.sh

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl libopencv-core406 libopencv-imgproc406 libjsoncpp25 && rm -rf /var/lib/apt/lists/*
COPY --from=solver /usr/lib/*/libgomp.so.1.0.0 /usr/local/lib/libgomp.so.1
COPY --from=solver /src/register3d /usr/local/bin/
COPY --from=rust-build /src/algorithms/point-cloud-registration/http/target/release/registration-http /usr/local/bin/
RUN ldconfig && ldd /usr/local/bin/register3d > /tmp/deps && ! grep -q "not found" /tmp/deps
USER 10001:10001
EXPOSE 8080
HEALTHCHECK --interval=20s --timeout=4s CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["registration-http"]
