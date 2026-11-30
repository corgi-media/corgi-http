//! JSON request/response helpers, SDK [`Api`] error mapping, and zero-boilerplate [`StdApi`].
//!
//! Handwritten endpoints, `#[derive(Endpoint)]` (`macros` feature), and code generators all call
//! [`request`], [`encode_body`], and [`parse_response`]. Lightweight callers and plugins can use
//! [`StdApi`] directly without defining custom error-mapping boilerplate, while full SDKs implement
//! [`Api`] once to parse service-specific error payloads.

use core::fmt;

use bytes::Bytes;
use http::header::{ACCEPT, CONTENT_TYPE, HeaderValue};
use http::{Method, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
pub use serde_json::Error;

use crate::{Body, Request, UriBuilder};

const APPLICATION_JSON: HeaderValue = HeaderValue::from_static("application/json");

/// Per-SDK policy mapping request-construction errors, non-2xx HTTP responses, and JSON codec
/// errors into the SDK's strongly-typed error enum.
pub trait Api {
    /// Domain error type returned as [`Endpoint::Error`](crate::Endpoint::Error).
    type Error: core::error::Error + Send + Sync + 'static;

    /// Converts a non-2xx HTTP response (with its buffered payload) into `Self::Error`.
    fn status_error(response: Response<Bytes>) -> Self::Error;

    /// Converts a JSON serialization or deserialization error into `Self::Error`.
    fn json_error(error: Error) -> Self::Error;

    /// Converts an `http::Error` raised while building a request into `Self::Error`.
    fn http_error(error: http::Error) -> Self::Error;
}

/// Ready-to-use default [`Api`] for lightweight plugins and callers that do not need a custom
/// upstream error-body schema.
#[derive(Debug, Clone, Copy, Default)]
pub struct StdApi;

/// Strongly-typed endpoint error produced by [`StdApi`].
pub enum JsonError {
    /// Server returned a non-2xx HTTP status code; retains status and raw payload bytes.
    Status {
        /// Non-2xx HTTP status code.
        status: StatusCode,
        /// Buffered error response body. Debug formatting shows only its length.
        body: Bytes,
    },
    /// Request JSON serialization or response JSON deserialization failed.
    Json(Error),
    /// Request URI or header construction failed.
    Http(http::Error),
}

impl fmt::Debug for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status { status, body } => f
                .debug_struct("Status")
                .field("status", status)
                .field("body_len", &body.len())
                .finish(),
            Self::Json(err) => f.debug_tuple("Json").field(err).finish(),
            Self::Http(err) => f.debug_tuple("Http").field(err).finish(),
        }
    }
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status { status, .. } => write!(f, "unexpected HTTP status {}", status.as_u16()),
            Self::Json(_) => f.write_str("JSON serialization or deserialization failed"),
            Self::Http(_) => f.write_str("invalid HTTP request component"),
        }
    }
}

impl core::error::Error for JsonError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Status { .. } => None,
            Self::Json(err) => Some(err),
            Self::Http(err) => Some(err),
        }
    }
}

impl Api for StdApi {
    type Error = JsonError;

    fn status_error(response: Response<Bytes>) -> Self::Error {
        let status = response.status();
        JsonError::Status {
            status,
            body: response.into_body(),
        }
    }

    fn json_error(error: Error) -> Self::Error {
        JsonError::Json(error)
    }

    fn http_error(error: http::Error) -> Self::Error {
        JsonError::Http(error)
    }
}

/// Builds a JSON [`Request`] with `accept: application/json` (and `content-type: application/json`
/// when `body` is `Some`), mapping URI or request-builder failures through [`Api::http_error`].
///
/// # Errors
///
/// Returns [`Api::http_error`] if `uri` or the request headers cannot form a valid HTTP request.
pub fn request<A: Api>(
    method: Method,
    uri: UriBuilder,
    body: Option<Body>,
) -> Result<Request, A::Error> {
    let built_uri = uri.build().map_err(A::http_error)?;
    let builder = http::Request::builder()
        .method(method)
        .uri(built_uri)
        .header(ACCEPT, APPLICATION_JSON);
    match body {
        Some(payload) => builder.header(CONTENT_TYPE, APPLICATION_JSON).body(payload),
        None => builder.body(Body::empty()),
    }
    .map_err(A::http_error)
}

/// Serializes `value` into an in-memory JSON [`Body`].
///
/// # Errors
///
/// Returns [`Api::json_error`] if `Serialize` fails.
pub fn encode_body<A: Api, T: Serialize + ?Sized>(value: &T) -> Result<Body, A::Error> {
    serde_json::to_vec(value)
        .map(Body::from)
        .map_err(A::json_error)
}

/// Decodes a 2xx response payload as JSON `T`, or delegates non-2xx responses to
/// [`Api::status_error`].
///
/// An empty 2xx body is treated as JSON `null` so `()` and `Option<T>` accept `204 No Content`.
///
/// # Errors
///
/// Returns [`Api::status_error`] when `!response.status().is_success()`, or [`Api::json_error`]
/// when JSON deserialization fails.
pub fn parse_response<A: Api, T: DeserializeOwned>(
    response: Response<Bytes>,
) -> Result<T, A::Error> {
    if !response.status().is_success() {
        return Err(A::status_error(response));
    }
    let body = response.body();
    let raw = if body.is_empty() { b"null" } else { &body[..] };
    serde_json::from_slice(raw).map_err(A::json_error)
}
