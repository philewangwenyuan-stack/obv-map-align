FROM rust:1.88-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo test --locked --release && cargo build --locked --release

FROM debian:bookworm-slim
COPY --from=build /src/target/release/platform-api /usr/local/bin/
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["platform-api"]
