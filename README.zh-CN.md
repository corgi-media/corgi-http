# corgi-http

在 Rust 中定义类型化 HTTP 端点，并通过你选择的传输实现执行请求。

[English](README.md) | 简体中文

## 快速上手

在仓库根目录运行 [reqwest 示例](crates/http/examples/reqwest.rs)。该示例向 httpbin 发送请求，并将 JSON 响应解码为 Rust 类型。

```sh
cargo run -p corgi-http --example reqwest --features macros,reqwest
```

另见 [hyper 示例](crates/http/examples/hyper.rs)和[手写请求示例](crates/http/examples/request.rs)。运行 `cargo doc -p corgi-http --all-features --no-deps --open` 可在本地打开 API 文档。

## 特性

默认不启用任何特性。

| 特性 | 用途 |
|---|---|
| `json` | 为 JSON 端点编码请求和解码响应 |
| `macros` | 使用 `corgi_http::macros::Endpoint` 派生端点（启用 `json`） |
| `reqwest` | 将 `reqwest::Client` 用作传输实现 |
| `hyper` | 将 `hyper_util::client::legacy::Client` 用作传输实现 |
| `tower` | 在 Tower `Service` 和传输实现之间双向转换 |

## 许可证

[MIT](LICENSE)
