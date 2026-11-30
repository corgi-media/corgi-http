<!-- Read when: Understanding why a contract has its shape, or proposing a change. -->
# Decisions

Append-only. Supersede an entry by adding a new entry that names it.

## 2026-11-25 Unified library crate plus proc-macro crate
Decision: Ship `corgi-http` (contracts, `Client`, `Body`, `Error`, `UriBuilder`, feature-gated client impls) alongside `corgi-http-macros`, reserving `crates/*` for future `codegen`.
Reason: Co-locating `Transport` and optional `reqwest`/`hyper` features allows direct foreign trait impls without wrapper structs while keeping SDK dependency graphs runtime-free.
Rejected: Five- or six-crate splits that force orphan-rule wrapper types (`ReqwestTransport`) and multi-crate `[patch.crates-io]` ceremony.

## 2026-11-25 First-class erased Client for AppState and plugins
Decision: Expose `Client` (`Arc`-backed erased `Transport`) with inherent `with`, `send`, and `execute` methods, and put `execute` directly on `Transport` rather than a separate free function.
Reason: Host servers store `Client` in `AppState` with zero generic parameters, and plugins derive scoped child `Client`s (`BaseUrl` + `Auth`) sharing the host connection pool while retaining full streaming upload/download support.
Rejected: Separate `BoxTransport` names or `Transport<B>` body type parameters that lose streaming uploads once erased.

## 2026-11-25 Dual-mode concrete Body
Decision: Represent request and response bodies with a single concrete `Body` backed by `Once(Bytes)` for in-memory payloads and `Stream(BoxBody)` (via `SyncWrapper`) for streams.
Reason: In-memory payloads stay zero-allocation, synchronously inspectable (`as_bytes`), and `O(1)` clonable (`try_clone`), while `!Sync`/`!Unpin` streaming uploads and downloads share the same `Request`/`Response` types.
Rejected: Associated `Transport::Body` generics that infect middleware stacks and block streaming requests.

## 2026-11-25 Concrete HTTP Error with ErrorKind plus typed CallError
Decision: Unify transport, middleware, and body failures in concrete `Error` (`ErrorKind` + `downcast_ref`), and return `CallError<E::Error>` (`Endpoint(E)` | `Http(Error)`) from `execute`.
Reason: Any middleware (`BaseUrl`, `Auth`, rate limiters) can fail with typed causes without nested `StackError<M1, StackError<M2, T>>` generics, while SDK domain errors remain unboxed.
Rejected: Preserving `T::Error` unchanged in `Middleware` or proliferating eight nested error enums.

## 2026-11-25 Bounded response buffering by default
Decision: Enforce `DEFAULT_MAX_RESPONSE_BYTES` (16 MiB, overridable per `Endpoint::max_response_bytes`) incrementally during frame collection for both 2xx and error responses, failing with `ErrorKind::BodyTooLarge`.
Reason: Prevents unbounded memory growth from oversized or streaming upstream responses before `Endpoint::parse` runs.
Rejected: Unbounded `collect()` or trusting `Content-Length` headers without counting streamed bytes.

## 2026-11-25 Value-chaining UriBuilder and default StdApi
Decision: Make `UriBuilder` value-chaining, provide `json::request` plus default `json::StdApi`, and use positional `#[endpoint(METHOD "/path", output = Type)]` with optional `api = ...`.
Reason: Handwritten endpoints drop to three lines, lightweight plugins define derived endpoints with zero `Api` boilerplate, and full SDKs still plug in custom error parsers via `api = ...`.
Rejected: Requiring 40 lines of custom `json::Api` boilerplate for simple endpoints or verbose `method = ..., path = ...` attributes.

## 2026-11-25 Sans-IO origin-form endpoints and single-step BaseUrl
Decision: `Endpoint::request` emits RFC 9112 origin-form URIs only; `BaseUrl::new` accepts `&str` or `Uri` in one step and rejects non-origin-form requests without invoking the inner transport.
Reason: Keeps endpoints deterministic for offline fixture tests, removes two-step URI parsing at call sites, and blocks credential leakage to attacker-supplied authorities.
Rejected: Silently overwriting existing request schemes/authorities in `BaseUrl`.

## 2026-11-25 Reqwest, hyper, and tower integrations
Decision: Implement `Transport` directly on `::reqwest::Client` (`reqwest` feature, `default-features = false`) and `hyper_util::client::legacy::Client<C, Body>` (`hyper` feature), plus `tower` adapters preserving per-clone `poll_ready` -> `call`.
Reason: Proves `Transport` across independent HTTP stacks while leaving TLS, HTTP/2, proxy, and redirect policy to the host application.
Rejected: Mirroring TLS feature flags inside `corgi-http` or pre-configuring client timeouts/redirects.

## 2026-11-25 Macro UI snapshot scope
Decision: `crates/http/tests/ui` snapshots only `syn::Error` diagnostics emitted by `corgi-http-macros`, not compiler trait-bound wording on expanded code.
Reason: Compiler diagnostic phrasing evolves across Rust releases whereas macro-emitted errors are deterministic.
Rejected: Snapshotting rustc trait errors that break CI on toolchain upgrades.

## 2026-11-26 Redact credentials from Debug and transport error surfaces
Decision: Omit raw payloads in `JsonError::Status` `Debug`, strip URLs from `reqwest` transport and body-stream errors (dropping nested causes that still retain a URL), redact query strings in `UriBuilder` `Debug`, reject `userinfo` in `BaseUrl::new` (`InvalidBaseUrl::HasUserInfo`), and mark credential headers sensitive in `#[derive(Endpoint)]`.
Reason: Upstream APIs frequently pass keys in query parameters, headers, or echoed error payloads; redacting them prevents accidental secret exposure in logs and panic traces.
Rejected: Relying solely on `reqwest::Error::without_url()` (which leaves nested `source` errors and streaming `Body` errors unredacted) or permitting `user:pass@host` in `BaseUrl`.

## 2026-11-26 BoxError conversion bounds and unified timeout classification
Decision: Expose `BoxError`, widen `Error::wrap`, `Body::new`, `Body::from_stream`, and `ServiceTransport` error bounds to `Into<BoxError>`, and classify timeout causes across transport, service, and body-stream paths as `ErrorKind::Timeout`.
Reason: `Box<dyn core::error::Error + Send + Sync>` does not implement `core::error::Error`, so `Into<BoxError>` is required to compose `tower::timeout::Timeout` and boxed body middlewares without double-boxing, while preserving `ErrorKind::Timeout` after response headers arrive.
Rejected: Restricting `ServiceTransport` and `Body` to concrete `core::error::Error` types or collapsing post-header read timeouts and Tower timeouts into `ErrorKind::Body` / `ErrorKind::Transport`.

## 2026-11-26 Typed timeout detection and JSON/wrapped-URL redaction
Decision: Supersedes the timeout-detection detail of `2026-11-26 BoxError conversion bounds and unified timeout classification` and extends `2026-11-26 Redact credentials from Debug and transport error surfaces`: classify timeouts strictly by type/code (`ErrorKind::Timeout`, `io::ErrorKind::TimedOut` via single-pass `io::Error::get_ref()` chain traversal, `reqwest::Error::is_timeout`, `hyper::Error::is_timeout`) while keeping `tower::timeout::error::Elapsed` as `ErrorKind::Transport` with `Elapsed` preserved in `Error::source()`; redact default JSON codec errors (`json::CodecError`) to category/line/column in both `StdApi` and `ResponseExt`; and strip or drop wrapped `Body`/`ServiceTransport` causes (including causes inside an existing `corgi_http::Error`) that still carry a `reqwest` URL.
Reason: String-matching `Debug`/`Display` risks false positives on unrelated errors, `tower-service` stays runtime-free without pulling in `tower/timeout` + `tokio`, and `serde_json::Error` / wrapped `reqwest::Error` causes can otherwise leak secret scalars or query parameters in logs.
Rejected: Text heuristics on `Debug`/`Display`, adding `tokio`/`tower` to normal `tower`-feature dependencies, or exposing raw `serde_json::Error` scalar snippets in default `StdApi` and `ResponseExt` errors.

## 2026-11-26 Imperative handwritten Request primitives without a parallel builder
Decision: Implement `TryFrom<UriBuilder> for http::Uri`, widen `UriBuilder::query_opt` to accept `Option<T>` (`T: Display`, where explicit turbofish on borrowed options uses `::<&U>` or relies on inference rather than `::<U>`), and add `Body::json` (`json` feature, returning `Result<Body, Error>` with redacted `json::CodecError`) instead of introducing a parallel fluent `RequestBuilder` or `RequestExt`.
Reason: Keeps `http::Request<Body>` as the sole request builder and exchange type while letting imperative callers pass `UriBuilder` directly to `Request::get`/`post`, pass `Option<&str>` or `Option<u32>` without `.as_ref()` (matching `query_many_opt`/`query_csv_opt`), and serialize JSON request bodies symmetrically with `ResponseExt::json`.
Rejected: Top-level method free functions (`get`/`post`), a `RequestExt::execute` trait duplicating `Client::send`, keeping `Option<&T>` on `query_opt` (which still forces `.as_ref()` on `Copy` scalars like `Option<u32>`), or a custom `RequestBuilder` wrapper.

## 2026-11-27 Preserve request body metadata and HTTP/1.1 trailers
Decision: Preserve size hints and end-of-stream state when wrapping HTTP bodies, including `!Sync` streams. For streaming HTTP/1.1 requests with `Trailer` and no explicit `Content-Length`, the reqwest and hyper transports hide the upper size bound before dispatch so the client can use chunked framing.
Reason: Exact size hints let clients infer `Content-Length` for ordinary uploads. With trailers, that inference can prevent the trailers from being sent.
Rejected: Discarding all size hints or applying HTTP/1.1 framing policy in the generic Tower adapter.

## 2026-11-27 Redact invalid UTF-8 body errors
Decision: Extend `2026-11-26 Redact credentials from Debug and transport error surfaces` to text decoding. `Body::text` and the `ResponseExt` text helpers return `ErrorKind::Body` with a `core::str::Utf8Error` cause on invalid UTF-8. Callers can downcast to `Utf8Error` for the error location.
Reason: `Utf8Error` preserves the error position and optional length. `FromUtf8Error` also retains the response payload and prints it in `Debug`.
Rejected: Storing `FromUtf8Error` as the cause of a text decoding failure.

## 2026-11-27 Field-level with function paths on path and query in Endpoint derive
Decision: Support optional `with = path::to::fn` on `#[endpoint(path)]` and `#[endpoint(query)]` fields in `corgi-http-macros`, passing `&Field` for `path` and `&T` (or projecting `Some(&T)` and omitting `None` on `Option<T>`) for `query` before encoding via `UriBuilder`.
Reason: Function paths parse without `syn/full`, avoid immediate-closure lints, and let credential types omit `Display` so accidental formatting fails at compile time without a parallel `Encode` trait.
Rejected: Accepting arbitrary closure expressions in `with`, introducing a public URI encoding trait overlapping `Display` on references, or handwriting `Endpoint` on authenticated endpoints.

## 2026-11-30 Require unique request header bindings in Endpoint derive
Decision: Reject multiple fields that bind the same case-insensitive header name. Point the diagnostic at the later binding. Handwritten endpoints can set repeated values through `http::HeaderMap`.
Reason: Each generated field calls `HeaderMap::insert`. Duplicate bindings previously made the effective value depend on field order and on whether an optional field was set.
Rejected: Appending implicitly, which would change request semantics for headers that permit only one value.

## 2026-11-30 Validate derived header names with the HTTP parser
Decision: Use the workspace `http` dependency in the proc macro to validate and normalize header names during expansion.
Reason: The shared parser enforces the same name limits as the HTTP types that the expanded code uses.
Rejected: Keeping a separate header syntax check in the proc macro.

## 2026-11-30 Balance diagnostic detail with credential redaction
Decision: Supersedes the `CodecError` and nested `reqwest` cause-dropping details of `2026-11-26 Redact credentials from Debug and transport error surfaces` and `2026-11-26 Typed timeout detection and JSON/wrapped-URL redaction`: remove `json::CodecError` so `StdApi`, `Body::json`, and `ResponseExt::json` expose `serde_json::Error` directly, and strip URLs only on direct `reqwest::Error` causes instead of dropping wrapped cause chains.
Reason: Truncating JSON decode errors to category/line/column and dropping wrapped transport causes obscures schema mismatches and underlying network failures during SDK troubleshooting, while headers, `UriBuilder`, `Body`/`JsonError::Status` debug output, and direct `reqwest::Error::without_url()` still protect credential carriers. Causes wrapped by caller-defined error types are the caller's redaction boundary; `corgi-http` does not scan or rewrite foreign error chains.
Rejected: Maintaining global `CodecError` truncation, discarding entire wrapped `source()` chains, or text-replacing URLs inside opaque wrapper `Display` output.

## 2026-11-30 Endpoint path templates and safe reqwest client builder
Decision: Add `EndpointTemplate` and `Endpoint::path_template` (auto-implemented by `#[derive(Endpoint)]` and attached to `Request::extensions` in `execute`), plus `reqwest::client_builder()` pre-configured with `redirect(Policy::none())` and `referer(false)`.
Reason: Gives logging and metrics middleware direct access to redacted route templates through standard `http::Extensions` without exposing path parameters or queries (accepting `http::Extensions`'s small per-request allocation on `execute`), and makes safe `reqwest` redirect/referer defaults one call away without dictating TLS or timeout choices.
Rejected: Requiring callers to duplicate route templates outside `#[derive(Endpoint)]`, adding custom logging hooks on `Client`, or relying solely on prose warnings for `reqwest` redirect safety.
