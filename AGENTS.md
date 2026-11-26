# AGENTS.md

Organization rules: https://github.com/corgi-media/.github/blob/main/AGENTS.md (local: `../.github/AGENTS.md`, read first when present; in standalone checkouts apply the invariants below and report if full policy is needed and unreachable). Before editing a file, check ancestor directories down to it for nested `AGENTS.md` files.

## Purpose

Transport-agnostic HTTP contracts for Rust clients, plugins, and SDKs.

## Layout

| Path | Role |
|---|---|
| `crates/http` | HTTP contracts and optional integrations |
| `crates/macros` | `#[derive(Endpoint)]` proc macro |
| `crates/http/tests` | Endpoint parity, loopback transport, and macro UI tests |
| `xtask` | Workspace checks |

For examples to follow, see [the client handle](crates/http/src/client.rs), [fallible middleware](crates/http/src/base_url.rs), and [handwritten and derived endpoints](crates/http/tests/derive.rs).

## Commands

- Docs: `cargo xtask agents-lint`. A local standalone checkout skips this check unless `CORGI_ORG_DIR` points to the organization checkout.
- Code: `cargo check -p corgi-http --all-features` and `cargo test -p corgi-http --all-features --test derive` (or `--test transports` / `--test ui`).
- Final gate for code, contract, dependency, or CI changes: `cargo xtask ci`.

## Invariants

- `Request<Body>` and `Response<Body>` (`http::Request` / `http::Response`) are the sole HTTP exchange types. Public APIs exclude wrapper exchange types, `serde_json::Value`, `String` errors, and unstable third-party types.
- The default and SDK feature graphs (`json`, `macros`, `tower`) stay free of async runtimes and HTTP clients. Async trait methods return `impl Future<Output = _> + Send` without `async-trait`.
- `#[derive(Endpoint)]` expands exclusively to public APIs shared with handwritten endpoints and code generators.
- When a contract blocks a downstream need, stop and propose a minimal contract update. Record accepted changes in [.agents/decisions.md](.agents/decisions.md).
- Read [.agents/README.md](.agents/README.md) before changing public items or features.
