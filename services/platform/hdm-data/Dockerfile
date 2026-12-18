FROM rust:1.88-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo test --locked --release && cargo build --locked --release

FROM debian:bookworm-slim
COPY --from=build /usr/lib/x86_64-linux-gnu/libssl.so.3 /usr/lib/x86_64-linux-gnu/libcrypto.so.3 /usr/local/lib/
RUN ldconfig
COPY --from=build /src/target/release/hdm-data /usr/local/bin/
USER 10001:10001
ENTRYPOINT ["hdm-data"]
CMD ["serve"]
