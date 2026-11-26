use core::fmt;

/// Boxed thread-safe dynamic error stored as an [`Error`] cause.
pub type BoxError = Box<dyn core::error::Error + Send + Sync + 'static>;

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
    ///
    /// When the `reqwest` feature is enabled, any URL attached to a direct `reqwest::Error` cause
    /// is stripped, and causes that still retain an immutable nested `reqwest` URL are omitted so
    /// query credentials cannot leak through [`Debug`] or [`Error::source`](core::error::Error::source).
    #[must_use]
    pub fn wrap<E>(kind: ErrorKind, message: &'static str, source: E) -> Self
    where
        E: Into<BoxError>,
    {
        let source = source.into();
        #[cfg(feature = "reqwest")]
        let source = crate::reqwest::sanitize_boxed_source(source);
        #[cfg(not(feature = "reqwest"))]
        let source = Some(source);
        Self {
            kind,
            message,
            source,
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

    /// Converts a boxed dynamic error into [`Error`], preserving an existing [`Error`]'s
    /// classification and message while redacting unsafe nested URLs, delegating `reqwest` errors
    /// to URL-stripping classification, and mapping timeout causes to [`ErrorKind::Timeout`].
    pub(crate) fn from_boxed(
        source: BoxError,
        default_kind: ErrorKind,
        default_message: &'static str,
        timeout_message: &'static str,
    ) -> Self {
        let source = match source.downcast::<Self>() {
            Ok(existing) => return existing.sanitized(),
            Err(source) => source,
        };
        #[cfg(feature = "reqwest")]
        let source = match source.downcast::<::reqwest::Error>() {
            Ok(reqwest_err) => {
                return crate::reqwest::classify_boxed_reqwest_error(
                    default_kind,
                    default_message,
                    timeout_message,
                    *reqwest_err,
                );
            }
            Err(source) => source,
        };
        let (kind, message) = if is_timeout_error(source.as_ref()) {
            (ErrorKind::Timeout, timeout_message)
        } else {
            (default_kind, default_message)
        };
        Self::wrap(kind, message, source)
    }

    #[cfg(feature = "reqwest")]
    pub(crate) fn sanitized(mut self) -> Self {
        if let Some(source) = self.source.take() {
            self.source = crate::reqwest::sanitize_boxed_source(source);
        }
        self
    }

    #[cfg(not(feature = "reqwest"))]
    fn sanitized(self) -> Self {
        self
    }

    /// Converts an arbitrary body error into [`Error`], preserving an existing [`Error`]'s
    /// classification and message (with URL redaction) and classifying timeout causes as
    /// [`ErrorKind::Timeout`].
    pub(crate) fn from_body_error<E>(error: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::from_boxed(
            error.into(),
            ErrorKind::Body,
            "body stream failed",
            "body stream timed out",
        )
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

/// Iterates through `first` and its underlying error chain once per layer, stepping into
/// [`std::io::Error::get_ref`] before falling back to [`core::error::Error::source`] because
/// `std::io::Error::source` skips its immediate custom payload when that payload has no inner
/// source.
pub(crate) fn error_chain<'a>(
    first: &'a (dyn core::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn core::error::Error + 'static)> {
    core::iter::successors(Some(first), |&cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .map(|inner| inner as &(dyn core::error::Error + 'static))
            .or_else(|| cause.source())
    })
}

pub(crate) fn is_timeout_error(err: &(dyn core::error::Error + 'static)) -> bool {
    error_chain(err).any(|cause| {
        if cause
            .downcast_ref::<Error>()
            .is_some_and(|corgi_err| corgi_err.kind() == ErrorKind::Timeout)
        {
            return true;
        }
        if cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::TimedOut)
        {
            return true;
        }
        #[cfg(feature = "reqwest")]
        if cause
            .downcast_ref::<::reqwest::Error>()
            .is_some_and(::reqwest::Error::is_timeout)
        {
            return true;
        }
        #[cfg(feature = "hyper")]
        if cause
            .downcast_ref::<::hyper::Error>()
            .is_some_and(::hyper::Error::is_timeout)
        {
            return true;
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    #[test]
    fn error_chain_traverses_alternating_io_wrappers_once_per_layer() {
        #[derive(Debug)]
        struct CountingWrapper {
            calls: Arc<AtomicUsize>,
            inner: BoxError,
        }

        impl fmt::Display for CountingWrapper {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("counting wrapper")
            }
        }

        impl core::error::Error for CountingWrapper {
            fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                Some(self.inner.as_ref())
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let mut current: BoxError = Box::new(std::io::Error::from(std::io::ErrorKind::TimedOut));
        for _ in 0..6 {
            current = Box::new(CountingWrapper {
                calls: Arc::clone(&calls),
                inner: current,
            });
            current = Box::new(std::io::Error::other(current));
        }

        assert!(is_timeout_error(current.as_ref()));
        assert_eq!(calls.load(Ordering::Relaxed), 6);
    }
}
