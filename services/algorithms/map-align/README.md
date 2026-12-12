# 地图配准服务

[平台部署](../../../README.md) · [HTTP 接口](docs/API.md) · [命令行](docs/CLI.md)

以下命令在 services/algorithms/map-align 中执行。直接运行 Rust 只用于内部调试，对外接入由平台 APISIX 统一鉴权。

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
