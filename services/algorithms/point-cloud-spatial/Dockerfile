FROM rust:1.88-bookworm AS build
WORKDIR /src
COPY spatial-core/include include/
COPY spatial-core/src/index.cpp ./
COPY algorithms/point-cloud-spatial/solver solver/
RUN g++ -std=c++20 -O3 -Wall -Wextra -Werror -Iinclude index.cpp solver/main.cpp "$(g++ -print-file-name=libsqlite3.a)" -pthread -ldl -o /tmp/hdm-spatial
COPY algorithms/point-cloud-spatial/tests/kernel.py ./
RUN python3 -B kernel.py /tmp/hdm-spatial
COPY platform/hdm-data/Cargo.toml platform/hdm-data/Cargo.lock ./
COPY platform/hdm-data/src src/
COPY platform/hdm-data/migrations migrations/
RUN cargo test --release --locked && cargo build --release --locked

FROM debian:bookworm-slim
COPY --from=build /usr/lib/x86_64-linux-gnu/libssl.so.3 /usr/lib/x86_64-linux-gnu/libcrypto.so.3 /usr/local/lib/
RUN ldconfig && install -d -m 0700 -o 10001 -g 10001 /var/lib/hdm-spatial
COPY --from=build /tmp/hdm-spatial /src/target/release/hdm-data /usr/local/bin/
USER 10001:10001
ENTRYPOINT ["hdm-data"]
CMD ["tasks"]
