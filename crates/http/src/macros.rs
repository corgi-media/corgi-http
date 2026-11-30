//! Declarative `#[derive(Endpoint)]` macro for typed JSON endpoints.
//!
//! Generated code expands exclusively to public [`UriBuilder`](crate::UriBuilder), [`http`], and
//! [`json`](crate::json) items—no hidden `__private` runtime glue exists, so handwritten endpoints
//! and future code generators share the exact same primitives.
//!
//! # Syntax
//!
//! ```text
//! // Zero-boilerplate form (uses `json::StdApi` and `json::JsonError` by default):
//! #[derive(Endpoint)]
//! #[endpoint(GET "/health", output = Health)]
//! pub struct GetHealth;
//!
//! // Full SDK form with custom `json::Api`, CSV query sets, headers, and custom byte cap:
//! #[derive(Endpoint)]
//! #[endpoint(GET "/movie/{id}", output = Movie, api = crate::TmdbApi, max_response_bytes = 4_194_304)]
//! pub struct MovieDetails {
//!     pub id: u64,
//!     #[endpoint(query)]
//!     pub language: Option<Language>,
//!     #[endpoint(query_csv = "append_to_response")]
//!     pub append: BTreeSet<MovieAppend>,
//!     #[endpoint(header = "if-none-match")]
//!     pub if_none_match: Option<String>,
//! }
//! ```
//!
//! ## Struct attribute `#[endpoint(METHOD "/path", output = Type, ...)]`
//!
//! - Positional `METHOD`: `GET`, `HEAD`, `OPTIONS`, `POST`, `PUT`, `PATCH`, or `DELETE`.
//! - Positional `"/path"`: origin-form path template validated at compile time and returned by
//!   [`Endpoint::path_template`](crate::Endpoint::path_template). Literal `%HH` sequences must use
//!   two ASCII hexadecimal digits. The macro preserves these sequences as written and rejects
//!   malformed ones at compile time.
//! - `output = ResponseType` (required).
//! - `api = path::to::ApiImpl` (optional; defaults to [`json::StdApi`](crate::json::StdApi)).
//! - `max_response_bytes = <expr>` (optional; defaults to [`DEFAULT_MAX_RESPONSE_BYTES`](crate::DEFAULT_MAX_RESPONSE_BYTES)).
//!
//! ## Field attribute `#[endpoint(...)]`
//!
//! Every struct field binds to exactly one role:
//!
//! - Implicit `{field_name}` placeholder in `"/path"`, or explicit `#[endpoint(path)]` /
//!   `#[endpoint(path = "rawName")]` when the URI placeholder is a Rust keyword (`{type}`),
//!   camelCase (`{movieId}`), or paired with `with = path::to::fn`
//!   (`#[endpoint(path, with = Token::as_str)]`). When `with` is set on `path`, the function
//!   receives `&Field` and its `Display` output is encoded via
//!   [`UriBuilder::segment`](crate::UriBuilder::segment).
//! - `#[endpoint(query)]` or `#[endpoint(query = "key")]` (optionally with
//!   `, with = path::to::fn`): single `Display` value or `Option<T>`. When `with` is set on
//!   `query`, the function receives `&T` for required fields, or projects `Some(&T)` and omits
//!   the parameter when `None` for `Option<T>` fields, passing the result to
//!   [`UriBuilder`](crate::UriBuilder) so credential types can omit `Display`.
//! - `#[endpoint(query_many)]` or `#[endpoint(query_many = "key")]`: iterable (or `Option<Iter>`)
//!   encoded as repeated `key=v1&key=v2` pairs.
//! - `#[endpoint(query_csv)]` or `#[endpoint(query_csv = "key")]`: iterable (or `Option<Iter>`)
//!   encoded as comma-joined `key=v1,v2` (omitted when empty).
//! - `#[endpoint(header = "header-name")]` or `#[endpoint(header = "header-name", sensitive)]`:
//!   single `Display` value or `Option<T>` request header (`authorization`,
//!   `proxy-authorization`, `cookie`, `set-cookie`, and `x-api-key` are marked sensitive
//!   automatically via [`http::HeaderValue::set_sensitive`], hiding their values in `HeaderMap`
//!   `Debug` output and disabling HTTP/2 header indexing). Each header name may bind to only one
//!   field, regardless of letter case. Use a handwritten endpoint for repeated header values.
//! - `#[endpoint(body)]`: at most one `serde::Serialize` field encoded as `application/json`.
//!
//! Optional query and header fields are detected syntactically from an `Option<...>` type path
//! (`Option<T>`, `core::option::Option<T>`, or `std::option::Option<T>`); type aliases hiding
//! `Option` are treated as required fields.

pub use corgi_http_macros::Endpoint;
