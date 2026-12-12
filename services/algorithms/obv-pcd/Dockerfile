FROM debian:bookworm-slim AS deps
RUN apt-get update && apt-get install -y --no-install-recommends \
    g++ pkg-config libdraco-dev libeigen3-dev libzip-dev libcurl4-openssl-dev libcpp-httplib-dev nlohmann-json3-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src

FROM deps AS build
COPY src/ ./
RUN g++ -std=c++20 -O2 -Wall -Wextra -I/usr/include/eigen3 $(pkg-config --cflags cpp-httplib) main.cpp -o /obv-pcd -ldraco -lzip -lcurl -lcpp-httplib -lz

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl libdraco7 libzip4 libcpp-httplib0.11 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /obv-pcd /usr/local/bin/
USER 10001:10001
EXPOSE 8080
HEALTHCHECK --interval=20s --timeout=4s CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["obv-pcd"]
