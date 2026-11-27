//! Direct [`Transport`] implementation for [`::reqwest::Client`].
//!
//! `corgi-http` enables no default `reqwest` features so applications remain in full control of
//! TLS (`rustls` vs `native-tls`), HTTP/2, proxies, timeouts, redirect policy, and `Referer`
//! header forwarding on their own `reqwest` dependency. By default `reqwest::Client::new()`
//! follows up to 10 redirects and sets `Referer` across redirects; configure
//! `reqwest::ClientBuilder::redirect` and `reqwest::ClientBuilder::referer(false)` in the host
//! application when stricter cross-origin or query-credential isolation is required.
//!
//! Transport and body errors strip the URL from the `reqwest` cause. When an outer wrapper error
//! or nested `reqwest` cause still retains an immutable URL, only the classified [`ErrorKind`] and
//! static message are kept.

pub use ::reqwest::Client;

use crate::body::{Body, prepare_h1_trailers};
use crate::error::{BoxError, Error, ErrorKind, error_chain, is_timeout_error};
use crate::transport::Transport;
use crate::{Request, Response};

impl Transport for ::reqwest::Client {
    async fn send(&self, mut request: Request) -> Result<Response, Error> {
        prepare_h1_trailers(&mut request);
        let (parts, body) = request.into_parts();
        let reqwest_body = match body.into_once() {
            Ok(bytes) => ::reqwest::Body::from(bytes),
            Err(stream) => ::reqwest::Body::wrap(stream),
        };
        let http_request = http::Request::from_parts(parts, reqwest_body);
        let reqwest_request = ::reqwest::Request::try_from(http_request)
            .map_err(|err| classify_reqwest_error("invalid reqwest request", err))?;

        let response = self
            .execute(reqwest_request)
            .await
            .map_err(|err| classify_reqwest_error("reqwest transport failed", err))?;

        let http_response: http::Response<::reqwest::Body> = response.into();
        Ok(http_response.map(Body::new))
    }
}

pub(crate) fn classify_boxed_reqwest_error(
    default_kind: ErrorKind,
    default_message: &'static str,
    timeout_message: &'static str,
    err: ::reqwest::Error,
) -> Error {
    if is_reqwest_timeout(&err) {
        wrap_reqwest_error(ErrorKind::Timeout, timeout_message, err)
    } else if default_kind == ErrorKind::Body {
        wrap_reqwest_error(ErrorKind::Body, default_message, err)
    } else {
        classify_reqwest_error(default_message, err)
    }
}

pub(crate) fn contains_reqwest_url(err: &(dyn core::error::Error + 'static)) -> bool {
    error_chain(err).any(|cause| {
        cause
            .downcast_ref::<::reqwest::Error>()
            .is_some_and(|req_err| req_err.url().is_some())
    })
}

pub(crate) fn sanitize_boxed_source(source: BoxError) -> Option<BoxError> {
    let source = match source.downcast::<Error>() {
        Ok(existing) => return Some(Box::new(existing.sanitized())),
        Err(source) => source,
    };
    let source = if source
        .downcast_ref::<::reqwest::Error>()
        .is_some_and(|req_err| req_err.url().is_some())
    {
        match source.downcast::<::reqwest::Error>() {
            Ok(reqwest_err) => Box::new(reqwest_err.without_url()) as BoxError,
            Err(source) => source,
        }
    } else {
        source
    };
    (!contains_reqwest_url(source.as_ref())).then_some(source)
}

fn is_reqwest_timeout(err: &::reqwest::Error) -> bool {
    err.is_timeout() || is_timeout_error(err)
}

fn classify_reqwest_error(default_message: &'static str, err: ::reqwest::Error) -> Error {
    if is_reqwest_timeout(&err) {
        wrap_reqwest_error(ErrorKind::Timeout, "reqwest transport timed out", err)
    } else {
        let kind = if err.is_connect() {
            ErrorKind::Transport
        } else if err.is_builder() {
            ErrorKind::InvalidRequest
        } else if err.is_body() || err.is_decode() {
            ErrorKind::Body
        } else {
            ErrorKind::Transport
        };
        wrap_reqwest_error(kind, default_message, err)
    }
}

fn wrap_reqwest_error(kind: ErrorKind, message: &'static str, err: ::reqwest::Error) -> Error {
    // Strip the outer URL before boxing; `Error::wrap` drops the cause if any nested error still
    // retains an immutable URL.
    Error::wrap(kind, message, err.without_url())
}
