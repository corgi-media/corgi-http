use core::fmt;

use bytes::Bytes;

use crate::error::CallError;
use crate::transport::Transport;
use crate::{Request, Response};

/// Default upper bound (16 MiB) for response bodies buffered when executing an [`Endpoint`].
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Static route template attached to [`Request::extensions`](http::Request::extensions) when
/// executing an [`Endpoint`] that provides [`Endpoint::path_template`].
///
/// Middleware and observability layers can read `EndpointTemplate` to log or record metrics by
/// route template without exposing concrete path parameters or query strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EndpointTemplate(&'static str);

impl EndpointTemplate {
    /// Creates an `EndpointTemplate` from a static route path template (such as `"/movie/{id}"`).
    #[must_use]
    pub const fn new(template: &'static str) -> Self {
        Self(template)
    }

    /// Returns the underlying static route path template string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for EndpointTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Sans-IO description of a single HTTP API operation.
///
/// Implementations must be pure and deterministic: [`Endpoint::request`] builds an origin-form
/// [`Request`] (`/path?query`) and [`Endpoint::parse`] decodes the buffered [`Response<Bytes>`]
/// (including mapping non-2xx error payloads into [`Endpoint::Error`]) without performing IO,
/// reading clocks, or touching global state.
pub trait Endpoint {
    /// Decoded domain value produced on success.
    type Output;

    /// Domain error produced when building the request or parsing the response fails.
    type Error: core::error::Error + Send + Sync + 'static;

    /// Optional static route path template for logging and metrics (for example `"/movie/{id}"`).
    ///
    /// When present, [`Client::execute`](crate::Client::execute) and
    /// [`Transport::execute`](crate::Transport::execute) insert it into the outbound request's
    /// [`http::Extensions`] before invoking the transport; calling [`Endpoint::request`] and
    /// [`Transport::send`] directly does not attach it automatically.
    ///
    /// `#[derive(Endpoint)]` always returns `Some` with the attribute's path literal. Handwritten
    /// implementations must ensure the returned template is static and contains no credentials.
    fn path_template(&self) -> Option<EndpointTemplate> {
        None
    }

    /// Maximum response body size in bytes buffered for both 2xx and non-2xx responses before
    /// aborting with [`ErrorKind::BodyTooLarge`](crate::ErrorKind::BodyTooLarge).
    fn max_response_bytes(&self) -> usize {
        DEFAULT_MAX_RESPONSE_BYTES
    }

    /// Builds the outbound origin-form HTTP request.
    ///
    /// # Errors
    ///
    /// Fails if parameters cannot form a valid HTTP request or body serialization fails.
    fn request(&self) -> Result<Request, Self::Error>;

    /// Parses the buffered HTTP response regardless of status code.
    ///
    /// # Errors
    ///
    /// Fails if the HTTP status represents an API error or the payload cannot be decoded.
    fn parse(&self, response: Response<Bytes>) -> Result<Self::Output, Self::Error>;
}

pub(crate) async fn execute_endpoint<T, E>(
    transport: &T,
    endpoint: &E,
) -> Result<E::Output, CallError<E::Error>>
where
    T: Transport + ?Sized,
    E: Endpoint + ?Sized,
{
    let mut request = endpoint.request().map_err(CallError::Endpoint)?;
    if let Some(template) = endpoint.path_template() {
        request.extensions_mut().insert(template);
    }
    let max_bytes = endpoint.max_response_bytes();
    let response = transport.send(request).await.map_err(CallError::Http)?;
    let (parts, body) = response.into_parts();
    let bytes = body
        .collect_limited(max_bytes)
        .await
        .map_err(CallError::Http)?;
    endpoint
        .parse(http::Response::from_parts(parts, bytes))
        .map_err(CallError::Endpoint)
}
