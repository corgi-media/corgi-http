# corgi-http

Define typed HTTP endpoints in Rust and run them over a transport you choose.

English | [简体中文](README.zh-CN.md)

## Quick start

From the repository root, run the [reqwest example](crates/http/examples/reqwest.rs). It sends a request to httpbin and decodes the JSON response into a Rust type.

```sh
cargo run -p corgi-http --example reqwest --features macros,reqwest
```

See also the [hyper example](crates/http/examples/hyper.rs) and the [handwritten request example](crates/http/examples/request.rs). To open the API docs locally, run `cargo doc -p corgi-http --all-features --no-deps --open`.

## Features

No features are enabled by default.

| Feature | Use it for |
|---|---|
| `json` | Encoding requests and decoding responses for JSON endpoints |
| `macros` | Deriving endpoints with `corgi_http::macros::Endpoint` (enables `json`) |
| `reqwest` | Using a `reqwest::Client` as a transport |
| `hyper` | Using a `hyper_util::client::legacy::Client` as a transport |
| `tower` | Adapting between a Tower `Service` and a transport |

## License

[MIT](LICENSE)
