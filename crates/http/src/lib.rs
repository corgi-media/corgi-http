//! Define typed HTTP endpoints and execute them over a transport you choose.
//!
//! An [`Endpoint`] builds a request and parses its response without I/O. A [`Transport`] executes
//! the request, and [`Middleware`] can scope it with a [`BaseUrl`], authentication, or other policy.
//! Applications can share a [`Client`] and derive handles with their own middleware using
//! [`Client::with`].
//!
//! [`Client::send`] returns a response with a potentially streaming [`Body`]. [`Client::execute`]
//! collects the body up to [`Endpoint::max_response_bytes`] before parsing it.
//!
//! # Credential and logging boundaries
//!
//! - Marking header values with [`http::HeaderValue::set_sensitive`]`(true)` hides them in
//!   [`http::HeaderMap`] `Debug` output and disables HTTP/2 header indexing.
//! - [`UriBuilder`] omits query parameters in `Debug`, and [`Body`] and `json::JsonError::Status`
//!   omit raw payload bytes in `Debug`.
//! - `Debug` output for a raw [`Request`] or [`http::Uri`] includes the path and query. A
//!   [`UriBuilder`] still shows its path, which can contain credentials. For request logs, record
//!   the method, the [`EndpointTemplate`] extension (populated from [`Endpoint::path_template`]
//!   on `execute`), and the response status.
//! - Redirects followed inside the underlying client bypass this client's middleware, including
//!   destination validation. For credentials in paths or queries, disable automatic redirects
//!   and `Referer` forwarding in the underlying client (for example via `reqwest::client_builder()`
//!   or `reqwest::ClientBuilder::redirect` and `reqwest::ClientBuilder::referer`).
//!
//! # Features
//!
//! No features are enabled by default.
//!
//! | Feature | Capability |
//! |---|---|
//! | `json` | `json::Api`, `json::StdApi`, and request and response helpers |
//! | `macros` | `#[derive(Endpoint)]` via `corgi_http::macros::Endpoint`. Enables `json` |
//! | `reqwest` | Direct [`Transport`] implementation for `reqwest::Client` and `reqwest::client_builder` |
//! | `hyper` | Direct [`Transport`] implementation for `hyper_util::client::legacy::Client` |
//! | `tower` | Bidirectional adapters between [`Transport`] and `tower_service::Service` |

pub use bytes;
pub use http;

mod base_url;
mod body;
mod client;
mod endpoint;
mod error;
mod middleware;
mod response;
mod transport;
pub mod uri;

#[cfg(feature = "hyper")]
pub mod hyper;
#[cfg(feature = "json")]
pub mod json;
#[cfg(feature = "macros")]
pub mod macros;
#[cfg(feature = "reqwest")]
pub mod reqwest;
#[cfg(feature = "tower")]
pub mod tower;

pub use base_url::{BaseUrl, InvalidBaseUrl, InvalidRequestUri};
pub use body::{Body, BodyDataStream};
pub use client::Client;
pub use endpoint::{DEFAULT_MAX_RESPONSE_BYTES, Endpoint, EndpointTemplate};
pub use error::{BodyTooLarge, BoxError, CallError, Error, ErrorKind};
pub use middleware::{Middleware, Stack};
pub use response::ResponseExt;
pub use transport::Transport;
pub use uri::UriBuilder;

/// HTTP request using [`Body`] as the default body type.
pub type Request<B = Body> = http::Request<B>;

/// HTTP response using [`Body`] as the default body type.
pub type Response<B = Body> = http::Response<B>;
