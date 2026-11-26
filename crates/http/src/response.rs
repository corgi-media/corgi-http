use bytes::Bytes;
use http::response::Parts;

use crate::Response;
use crate::body::Body;
use crate::error::Error;
#[cfg(feature = "json")]
use crate::error::ErrorKind;

/// Ergonomic body-collection helpers on [`Response<Body>`] for imperative callers.
///
/// Because [`Transport::send`](crate::Transport::send) returns `Ok(Response)` for every HTTP status
/// code (including 4xx and 5xx), these helpers read and decode the body unconditionally without
/// checking [`Response::status`]. Inspect `response.status().is_success()` before decoding (or use
/// [`Endpoint`](crate::Endpoint) / `json::parse_response`) when non-2xx statuses should fail.
///
/// All buffered helpers enforce [`DEFAULT_MAX_RESPONSE_BYTES`](crate::DEFAULT_MAX_RESPONSE_BYTES)
/// by default; use [`Body::collect_limited`] via `response.into_body()` when a larger or smaller
/// cap is needed.
pub trait ResponseExt {
    /// Consumes the response, returning its header [`Parts`] and buffered [`Bytes`].
    fn into_bytes(self) -> impl Future<Output = Result<(Parts, Bytes), Error>> + Send;

    /// Consumes the response and buffers the body into [`Bytes`].
    fn bytes(self) -> impl Future<Output = Result<Bytes, Error>> + Send;

    /// Consumes the response, returning its header [`Parts`] and validated UTF-8 text.
    fn into_text(self) -> impl Future<Output = Result<(Parts, String), Error>> + Send;

    /// Consumes the response and decodes the body as validated UTF-8 text.
    fn text(self) -> impl Future<Output = Result<String, Error>> + Send;

    /// Consumes the response, returning its header [`Parts`] and JSON-decoded payload.
    ///
    /// Decodes the response body only and does not check [`Response::status`]; check
    /// `response.status().is_success()` first (or use [`json::parse_response`](crate::json::parse_response))
    /// when non-2xx responses must be rejected.
    #[cfg(feature = "json")]
    fn into_json<T: serde::de::DeserializeOwned>(
        self,
    ) -> impl Future<Output = Result<(Parts, T), Error>> + Send;

    /// Consumes the response and JSON-decodes the body as `T`.
    ///
    /// Decodes the response body only and does not check [`Response::status`]; check
    /// `response.status().is_success()` first (or use [`json::parse_response`](crate::json::parse_response))
    /// when non-2xx responses must be rejected.
    #[cfg(feature = "json")]
    fn json<T: serde::de::DeserializeOwned>(self) -> impl Future<Output = Result<T, Error>> + Send;
}

impl ResponseExt for Response<Body> {
    async fn into_bytes(self) -> Result<(Parts, Bytes), Error> {
        let (parts, body) = self.into_parts();
        let bytes = body.bytes().await?;
        Ok((parts, bytes))
    }

    async fn bytes(self) -> Result<Bytes, Error> {
        self.into_body().bytes().await
    }

    async fn into_text(self) -> Result<(Parts, String), Error> {
        let (parts, body) = self.into_parts();
        let text = body.text().await?;
        Ok((parts, text))
    }

    async fn text(self) -> Result<String, Error> {
        self.into_body().text().await
    }

    #[cfg(feature = "json")]
    async fn into_json<T: serde::de::DeserializeOwned>(self) -> Result<(Parts, T), Error> {
        let (parts, bytes) = self.into_bytes().await?;
        let slice = if bytes.is_empty() {
            b"null"
        } else {
            &bytes[..]
        };
        let value = serde_json::from_slice(slice).map_err(|err| {
            Error::wrap(
                ErrorKind::Body,
                "failed to decode JSON response",
                crate::json::CodecError::from(err),
            )
        })?;
        Ok((parts, value))
    }

    #[cfg(feature = "json")]
    async fn json<T: serde::de::DeserializeOwned>(self) -> Result<T, Error> {
        let (_, value) = self.into_json::<T>().await?;
        Ok(value)
    }
}
