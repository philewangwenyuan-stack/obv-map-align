FROM rust:1.88-slim-bookworm AS rust-build
COPY runtime /src/runtime
COPY platform/unified-api/src/planning.rs /src/platform/unified-api/src/planning.rs
COPY algorithms/planning /src/algorithms/planning
WORKDIR /src/algorithms/workorder-dispatch/http
COPY algorithms/workorder-dispatch/http .
RUN cargo test --locked --release && cargo build --locked --release

FROM debian:bookworm-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends g++ nlohmann-json3-dev
COPY algorithms/planning /src/planning
COPY algorithms/workorder-dispatch/solver /src/workorder-dispatch/solver
RUN g++ -std=c++20 -O2 -Wall -Wextra /src/workorder-dispatch/solver/main.cpp -o /workorder-dispatch

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl && rm -rf /var/lib/apt/lists/*
COPY --from=build /workorder-dispatch /usr/local/bin/
COPY --from=rust-build /src/algorithms/workorder-dispatch/http/target/release/workorder-dispatch-http /usr/local/bin/
USER 10001:10001
EXPOSE 8080
HEALTHCHECK --interval=20s --timeout=4s CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["workorder-dispatch-http"]
