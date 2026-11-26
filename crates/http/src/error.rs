use core::fmt;

/// Boxed thread-safe dynamic error stored as an [`Error`] cause.
pub(crate) type BoxError = Box<dyn core::error::Error + Send + Sync + 'static>;

/// High-level failure category of an HTTP [`Error`].
///
/// Middleware such as retry policies or circuit breakers inspect `ErrorKind` without coupling to
/// a specific transport crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Request URI, header, or precondition failed validation before reaching the network.
    InvalidRequest,
    /// Credential validation or authentication failed in middleware.
    Auth,
    /// A middleware rejected the exchange (for example rate limiting or policy enforcement).
    Middleware,
    /// Network connection, TLS handshake, or HTTP protocol exchange failed.
    Transport,
    /// The exchange timed out.
    Timeout,
    /// Reading, decoding, or streaming a body failed.
    Body,
    /// Buffered body exceeded the configured byte limit.
    BodyTooLarge,
}

/// Concrete transport, middleware, or body error.
///
/// `Display` describes only this layer's failure in lowercase without a trailing period; any
/// underlying cause is exposed exclusively via [`Error::source`](core::error::Error::source) and
/// [`Error::downcast_ref`].
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: &'static str,
    source: Option<BoxError>,
}

impl Error {
    /// Creates an error with `kind` and static lowercase description `message`.
    #[must_use]
    pub fn new(kind: ErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            message,
            source: None,
        }
    }

    /// Creates an error with `kind`, `message`, and an underlying `source` cause.
    #[must_use]
    pub fn wrap<E>(kind: ErrorKind, message: &'static str, source: E) -> Self
    where
        E: core::error::Error + Send + Sync + 'static,
    {
        Self {
            kind,
            message,
            source: Some(Box::new(source)),
        }
    }

    /// Creates a [`ErrorKind::BodyTooLarge`] error recording `limit` bytes.
    #[must_use]
    pub fn body_too_large(limit: usize) -> Self {
        Self::wrap(
            ErrorKind::BodyTooLarge,
            "body exceeded configured byte limit",
            BodyTooLarge { limit },
        )
    }

    /// Converts an arbitrary body error into [`Error`], preserving an existing [`Error`] unchanged
    /// instead of double-wrapping it.
    pub(crate) fn from_body_error<E>(error: E) -> Self
    where
        E: core::error::Error + Send + Sync + 'static,
    {
        match crate::body::try_downcast::<Self, E>(error) {
            Ok(existing) => existing,
            Err(other) => Self::wrap(ErrorKind::Body, "body stream failed", other),
        }
    }

    /// Returns the high-level category of this error.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Attempts to downcast the immediate underlying cause to `E`.
    #[must_use]
    pub fn downcast_ref<E: core::error::Error + 'static>(&self) -> Option<&E> {
        self.source.as_deref()?.downcast_ref::<E>()
    }

    /// Consumes this error and returns its boxed underlying cause, if any.
    #[must_use]
    pub fn into_source(self) -> Option<BoxError> {
        self.source
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl core::error::Error for Error {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|err| err as &(dyn core::error::Error + 'static))
    }
}

impl From<http::Error> for Error {
    fn from(error: http::Error) -> Self {
        Self::wrap(ErrorKind::InvalidRequest, "invalid HTTP component", error)
    }
}

macro_rules! impl_from_http_component_error {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl From<$ty> for Error {
                fn from(error: $ty) -> Self {
                    Self::wrap(ErrorKind::InvalidRequest, "invalid HTTP component", error)
                }
            }
        )+
    };
}

impl_from_http_component_error!(
    http::status::InvalidStatusCode,
    http::method::InvalidMethod,
    http::uri::InvalidUri,
    http::uri::InvalidUriParts,
    http::header::InvalidHeaderName,
    http::header::InvalidHeaderValue,
);

/// Cause attached to [`ErrorKind::BodyTooLarge`] errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyTooLarge {
    limit: usize,
}

impl BodyTooLarge {
    /// Configured byte limit that was exceeded.
    #[must_use]
    pub fn limit(&self) -> usize {
        self.limit
    }
}

impl fmt::Display for BodyTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "body exceeded limit of {} bytes", self.limit)
    }
}

impl core::error::Error for BodyTooLarge {}

/// Combined error returned by [`Client::execute`](crate::Client::execute) and
/// [`Transport::execute`](crate::Transport::execute), keeping the SDK's endpoint error typed while
/// unifying transport, middleware, and body-limit failures under [`Error`].
#[derive(Debug)]
pub enum CallError<E> {
    /// [`Endpoint::request`](crate::Endpoint::request) or [`Endpoint::parse`](crate::Endpoint::parse) failed.
    Endpoint(E),
    /// Transport, middleware, or response body collection failed.
    Http(Error),
}

impl<E> fmt::Display for CallError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Endpoint(_) => f.write_str("endpoint failed"),
            Self::Http(_) => f.write_str("HTTP exchange failed"),
        }
    }
}

impl<E> core::error::Error for CallError<E>
where
    E: core::error::Error + 'static,
{
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Endpoint(error) => Some(error),
            Self::Http(error) => Some(error),
        }
    }
}
