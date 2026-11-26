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
    #[must_use]
    pub fn wrap<E>(kind: ErrorKind, message: &'static str, source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self {
            kind,
            message,
            source: Some(source.into()),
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

    /// Converts a boxed dynamic error into [`Error`], preserving an existing [`Error`] unchanged,
    /// delegating `reqwest` errors to URL-stripping classification, and mapping timeout causes to
    /// [`ErrorKind::Timeout`].
    pub(crate) fn from_boxed(
        source: BoxError,
        default_kind: ErrorKind,
        default_message: &'static str,
        timeout_message: &'static str,
    ) -> Self {
        let source = match source.downcast::<Self>() {
            Ok(existing) => return *existing,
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
        if is_timeout_error(source.as_ref()) {
            Self::wrap(ErrorKind::Timeout, timeout_message, source)
        } else {
            Self::wrap(default_kind, default_message, source)
        }
    }

    /// Converts an arbitrary body error into [`Error`], preserving an existing [`Error`] unchanged
    /// and classifying timeout causes as [`ErrorKind::Timeout`].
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

pub(crate) fn is_timeout_error(err: &(dyn core::error::Error + 'static)) -> bool {
    let mut current = Some(err);
    while let Some(cause) = current {
        if let Some(corgi_err) = cause.downcast_ref::<Error>() {
            if corgi_err.kind() == ErrorKind::Timeout {
                return true;
            }
        }
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>() {
            if io_err.kind() == std::io::ErrorKind::TimedOut {
                return true;
            }
        }
        #[cfg(feature = "reqwest")]
        if let Some(reqwest_err) = cause.downcast_ref::<::reqwest::Error>() {
            if reqwest_err.is_timeout() {
                return true;
            }
        }
        #[cfg(feature = "hyper")]
        if let Some(hyper_err) = cause.downcast_ref::<::hyper::Error>() {
            if hyper_err.is_timeout() {
                return true;
            }
        }
        if cause.source().is_none() && is_leaf_timeout_sentinel(cause) {
            return true;
        }
        current = cause.source();
    }
    false
}

struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
    truncated: bool,
}

impl<const N: usize> StackBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
            truncated: false,
        }
    }

    fn as_str(&self) -> Option<&str> {
        if self.truncated {
            return None;
        }
        core::str::from_utf8(&self.buf[..self.len]).ok()
    }
}

impl<const N: usize> fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let Some(end) = self.len.checked_add(bytes.len()).filter(|&end| end <= N) else {
            self.truncated = true;
            return Err(fmt::Error);
        };
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

fn is_leaf_timeout_sentinel(cause: &(dyn core::error::Error + 'static)) -> bool {
    use core::fmt::Write as _;

    let mut dbg = StackBuf::<32>::new();
    if write!(dbg, "{cause:?}").is_err() {
        return false;
    }
    let Some(dbg_str) = dbg.as_str() else {
        return false;
    };
    if !matches!(dbg_str, "Elapsed(())" | "TimeoutError(())" | "TimedOut") {
        return false;
    }

    let mut disp = StackBuf::<64>::new();
    if write!(disp, "{cause}").is_err() {
        return false;
    }
    matches!(
        (dbg_str, disp.as_str()),
        (
            "Elapsed(())",
            Some("request timed out" | "deadline has elapsed")
        ) | (
            "TimeoutError(())",
            Some("data was not received within the designated timeout")
        ) | ("TimedOut", Some("operation timed out" | "timed out"))
    )
}
