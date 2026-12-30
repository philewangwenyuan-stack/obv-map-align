FROM rust:1.88-bookworm AS build
WORKDIR /src
COPY runtime/ runtime/
COPY api-docs/src/guides/point-cloud-deviation.md api-docs/src/guides/
COPY algorithms/point-cloud-deviation/ algorithms/point-cloud-deviation/
WORKDIR /src/algorithms/point-cloud-deviation/http
RUN g++ -std=c++20 -Wall -Wextra -O3 ../solver/main.cpp -o /tmp/deviation && python3 -B ../tests/kernel.py /tmp/deviation && python3 -B ../tests/inspection.py /tmp/deviation
RUN cargo test --release --locked && cargo build --release --locked

FROM debian:bookworm-slim
COPY --from=build /tmp/deviation /usr/local/bin/deviation
COPY --from=build /src/algorithms/point-cloud-deviation/http/target/release/point-cloud-deviation /usr/local/bin/
USER 10001:10001
ENTRYPOINT ["point-cloud-deviation"]
