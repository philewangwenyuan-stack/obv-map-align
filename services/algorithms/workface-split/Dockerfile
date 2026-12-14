FROM rust:1.88-slim-bookworm AS rust-build
COPY runtime /src/runtime
COPY platform/unified-api/src/planning.rs /src/platform/unified-api/src/planning.rs
COPY algorithms/planning /src/algorithms/planning
WORKDIR /src/algorithms/workface-split/http
COPY algorithms/workface-split/http .
RUN cargo test --locked --release && cargo build --locked --release

FROM debian:bookworm-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends g++ nlohmann-json3-dev libgeos-dev
COPY algorithms/planning /src/planning
COPY algorithms/workface-split/solver /src/workface-split/solver
RUN g++ -std=c++20 -O2 -Wall -Wextra /src/workface-split/solver/main.cpp -o /workface-split -lgeos_c

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl libgeos-c1v5 && rm -rf /var/lib/apt/lists/*
COPY --from=build /workface-split /usr/local/bin/
COPY --from=rust-build /src/algorithms/workface-split/http/target/release/workface-split-http /usr/local/bin/
USER 10001:10001
EXPOSE 8080
HEALTHCHECK --interval=20s --timeout=4s CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["workface-split-http"]
