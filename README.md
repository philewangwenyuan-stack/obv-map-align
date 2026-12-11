# OBV 栅格地图配准

将 ROS 三值占据栅格的 PGM/YAML 放置到 OBV 坐标系，或将移动图配准到参考图。C++20 求解器提供命令行入口，Rust HTTP 服务提供同一套放置、配准和复核结果。

## 目录

```text
obv-map-align/
├── solver/src/         C++20 求解器与命令行入口
├── http/               Rust HTTP 服务、Cargo.toml 和 Cargo.lock
├── config/             带注释的配准示例配置
├── docs/               命令行说明、HTTP API 和 OpenAPI 定义
├── CMakeLists.txt      C++ 构建入口
├── Dockerfile          C++ 和 Rust 的多阶段镜像构建
└── compose.yaml       容器启动入口
```

本地构建产物写入 `build/` 和 `http/target/`。本机已有的地图、叠加图和性能结果在工作区的 `outputs/obv-map-align/`，位于源码目录之外。

## Docker 启动

从项目根目录运行：

```sh
docker compose up -d --build
curl --fail http://127.0.0.1:8765/health
```

服务提供 `GET /health`、`POST /v1/place` 和 `POST /v1/align`。默认从宿主机的 `127.0.0.1:8765` 访问。

## 本地构建

C++ 需要 CMake、支持 C++20 的编译器、OpenCV 4（`core`、`imgproc`、`imgcodecs`）和 yaml-cpp。HTTP 服务需要 Rust 1.88 或更高版本。以下命令适用于 Linux 或 WSL，在项目根目录运行：

```sh
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release
cargo build --release --locked --manifest-path http/Cargo.toml
```

依赖安装在自定义目录时，用 `OpenCV_DIR` 和 `CMAKE_PREFIX_PATH` 指定位置。只使用 C++ 命令行时，执行前两条即可。启动本地 HTTP 服务：

```sh
./http/target/release/obv-http --binary ./build/obv-map-align --port 8765
```

## 使用说明

- [命令行用法、配准模式和附件复跑](docs/CLI.md)
- [HTTP API、Docker 部署和 PowerShell 示例](docs/API.md)
- [OpenAPI 3.1 接口定义](docs/openapi.yaml)
- [配准示例配置](config/alignment.yaml)
