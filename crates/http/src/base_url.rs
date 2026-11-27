use core::fmt;

use http::Uri;
use http::header::HOST;
use http::uri::{Authority, PathAndQuery, Scheme};

use crate::error::{Error, ErrorKind};
use crate::middleware::Middleware;
use crate::transport::Transport;
use crate::{Request, Response};

/// [`Middleware`] that resolves origin-form request URIs (`/path?query`) against a fixed scheme,
/// authority, and optional path prefix.
///
/// Requests that are not in RFC 9112 origin form (for example requests that already carry a scheme
/// or authority, or whose path does not start with `/`) are rejected with
/// [`ErrorKind::InvalidRequest`] and [`InvalidRequestUri`] before reaching the inner transport.
/// The middleware discards any supplied `Host` header so the transport can derive it from the
/// resolved URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseUrl {
    scheme: Scheme,
    authority: Authority,
    prefix: String,
}

impl BaseUrl {
    /// Constructs a `BaseUrl` from an absolute URI or URI string with an optional path prefix and
    /// no query string.
    ///
    /// Trailing slashes on the base path prefix are normalized so joining `https://api.example/3/`
    /// with `/movie/550` yields `https://api.example/3/movie/550`.
    ///
    /// # Errors
    ///
    /// Fails if `base` is not a valid URI, lacks a scheme or authority, contains `userinfo`
    /// credentials, or includes a query string.
    pub fn new<U>(base: U) -> Result<Self, InvalidBaseUrl>
    where
        U: TryInto<Uri>,
    {
        let uri = base.try_into().map_err(|_| InvalidBaseUrl::InvalidUri)?;
        let parts = uri.into_parts();
        let scheme = parts.scheme.ok_or(InvalidBaseUrl::MissingScheme)?;
        let authority = parts.authority.ok_or(InvalidBaseUrl::MissingAuthority)?;
        if authority.as_str().contains('@') {
            return Err(InvalidBaseUrl::HasUserInfo);
        }
        let path_and_query = parts.path_and_query;
        if path_and_query
            .as_ref()
            .and_then(PathAndQuery::query)
            .is_some()
        {
            return Err(InvalidBaseUrl::HasQuery);
        }
        let prefix = path_and_query
            .as_ref()
            .map_or("", PathAndQuery::path)
            .trim_end_matches('/')
            .to_owned();
        Ok(Self {
            scheme,
            authority,
            prefix,
        })
    }

    fn resolve(&self, uri: &Uri) -> Result<Uri, InvalidRequestUri> {
        if uri.scheme().is_some() || uri.authority().is_some() {
            return Err(InvalidRequestUri::NotOriginForm);
        }
        let Some(pq) = uri.path_and_query() else {
            return Err(InvalidRequestUri::NotOriginForm);
        };
        if !pq.path().starts_with('/') {
            return Err(InvalidRequestUri::NotOriginForm);
        }
        let combined: PathAndQuery = if self.prefix.is_empty() {
            pq.clone()
        } else {
            let mut joined = String::with_capacity(self.prefix.len() + pq.as_str().len());
            joined.push_str(&self.prefix);
            joined.push_str(pq.as_str());
            PathAndQuery::try_from(joined).map_err(|_| InvalidRequestUri::InvalidJoinedPath)?
        };
        let mut parts = http::uri::Parts::default();
        parts.scheme = Some(self.scheme.clone());
        parts.authority = Some(self.authority.clone());
        parts.path_and_query = Some(combined);
        Uri::from_parts(parts).map_err(|_| InvalidRequestUri::InvalidJoinedPath)
    }
}

impl Middleware for BaseUrl {
    async fn handle<T: Transport>(
        &self,
        mut request: Request,
        next: &T,
    ) -> Result<Response, Error> {
        let resolved = self.resolve(request.uri()).map_err(|err| {
            Error::wrap(
                ErrorKind::InvalidRequest,
                "base URL requires an origin-form request URI",
                err,
            )
        })?;
        *request.uri_mut() = resolved;
        request.headers_mut().remove(HOST);
        next.send(request).await
    }
}

/// Reason a value cannot be used to construct a [`BaseUrl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidBaseUrl {
    /// Input string could not be parsed as an [`http::Uri`].
    InvalidUri,
    /// Base URI has no scheme (such as `https`).
    MissingScheme,
    /// Base URI has no authority (such as `api.example.com`).
    MissingAuthority,
    /// Base URI authority contains `userinfo` (`user:password@`).
    HasUserInfo,
    /// Base URI contains a query string, which cannot be merged unambiguously with endpoint queries.
    HasQuery,
}

impl fmt::Display for InvalidBaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidUri => "base URL is not a valid URI",
            Self::MissingScheme => "base URL has no scheme",
            Self::MissingAuthority => "base URL has no authority",
            Self::HasUserInfo => "base URL must not contain userinfo credentials",
            Self::HasQuery => "base URL must not contain a query string",
        })
    }
}

impl core::error::Error for InvalidBaseUrl {}

/// Reason [`BaseUrl`] rejected an outbound request URI before calling the inner transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidRequestUri {
    /// Request URI already contained a scheme/authority or lacked a leading `/` path.
    NotOriginForm,
    /// Prefix and request path could not be combined into a valid URI.
    InvalidJoinedPath,
}

impl fmt::Display for InvalidRequestUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotOriginForm => "request URI is not in origin form",
            Self::InvalidJoinedPath => "joined base prefix and request path is invalid",
        })
    }
}

impl core::error::Error for InvalidRequestUri {}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicUsize, Ordering};

    use http::StatusCode;

    use super::*;
    use crate::Body;

    #[derive(Default)]
    struct SpyTransport {
        calls: AtomicUsize,
        last_uri: std::sync::Mutex<String>,
        last_host: std::sync::Mutex<Option<http::HeaderValue>>,
    }

    impl Transport for SpyTransport {
        async fn send(&self, request: Request) -> Result<Response, Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.last_uri.lock().unwrap() = request.uri().to_string();
            *self.last_host.lock().unwrap() = request.headers().get(HOST).cloned();
            Ok(http::Response::builder()
                .status(StatusCode::OK)
                .body(Body::empty())
                .unwrap())
        }
    }

    #[tokio::test]
    async fn accepts_str_and_resolves_origin_form() {
        let spy = SpyTransport::default();
        let client = (&spy).with(BaseUrl::new("https://api.example.com/3/").unwrap());
        let req = http::Request::get("/movie/550?language=en-US")
            .header(HOST, "stale.example")
            .body(Body::empty())
            .unwrap();

        client.send(req).await.unwrap();
        assert_eq!(spy.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            &*spy.last_uri.lock().unwrap(),
            "https://api.example.com/3/movie/550?language=en-US"
        );
        assert_eq!(*spy.last_host.lock().unwrap(), None);
    }

    #[tokio::test]
    async fn rejects_invalid_base_and_non_origin_form_without_calling_transport() {
        assert_eq!(BaseUrl::new("not a uri"), Err(InvalidBaseUrl::InvalidUri));
        assert_eq!(
            BaseUrl::new("/relative"),
            Err(InvalidBaseUrl::MissingScheme)
        );
        assert_eq!(
            BaseUrl::new("https://user:secret@api.example.com/3"),
            Err(InvalidBaseUrl::HasUserInfo)
        );
        assert_eq!(
            BaseUrl::new("https://@api.example.com/3"),
            Err(InvalidBaseUrl::HasUserInfo)
        );
        assert_eq!(
            BaseUrl::new("https://api.example.com/3?foo=1"),
            Err(InvalidBaseUrl::HasQuery)
        );

        let spy = SpyTransport::default();
        let client = (&spy).with(BaseUrl::new("https://api.example.com/3").unwrap());
        let absolute = http::Request::get("https://evil.example.com/steal")
            .body(Body::empty())
            .unwrap();

        let err = client.send(absolute).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidRequest);
        assert_eq!(
            err.downcast_ref::<InvalidRequestUri>(),
            Some(&InvalidRequestUri::NotOriginForm)
        );
        assert_eq!(spy.calls.load(Ordering::SeqCst), 0);
    }
}
