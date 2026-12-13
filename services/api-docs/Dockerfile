FROM rust:1.88-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src/ ./src/
COPY web/ ./web/
RUN cargo test --release --locked && cargo build --release --locked

FROM debian:bookworm-slim AS assets
ADD https://registry.npmjs.org/@scalar/api-reference/-/api-reference-1.88.0.tgz /scalar.tgz
RUN echo '89780de007c6cc852d912f8a00be62e6084d8e88a11272b10b2c1020e9ade549  /scalar.tgz' | sha256sum -c - \
    && mkdir /assets && tar xOf /scalar.tgz package/dist/browser/standalone.js > /assets/scalar.js \
    && tar xOf /scalar.tgz package/LICENSE > /assets/LICENSE

FROM debian:bookworm-slim
COPY --from=builder /src/target/release/api-docs /usr/local/bin/
COPY --from=assets /assets /assets
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["api-docs"]
