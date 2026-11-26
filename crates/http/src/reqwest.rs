//! Direct [`Transport`] implementation for [`::reqwest::Client`].
//!
//! `corgi-http` enables no default `reqwest` features so applications remain in full control of
//! TLS (`rustls` vs `native-tls`), HTTP/2, proxies, timeouts, and redirect policies on their own
//! `reqwest` dependency.
//!
//! Transport errors strip the URL from the reqwest cause. If a nested reqwest cause still carries
//! a URL, only the error kind and message are retained.

pub use ::reqwest::Client;

use core::error::Error as _;

use crate::body::{Body, Kind};
use crate::error::{Error, ErrorKind, is_timeout_error};
use crate::transport::Transport;
use crate::{Request, Response};

impl Transport for ::reqwest::Client {
    async fn send(&self, request: Request) -> Result<Response, Error> {
        let (parts, body) = request.into_parts();
        let reqwest_body = match body.into_kind() {
            Kind::Once(bytes) => ::reqwest::Body::from(bytes),
            Kind::Stream(stream) => ::reqwest::Body::wrap(stream),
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

fn is_reqwest_timeout(err: &::reqwest::Error) -> bool {
    err.is_timeout() || is_timeout_error(err)
}

fn classify_reqwest_error(message: &'static str, err: ::reqwest::Error) -> Error {
    let kind = if is_reqwest_timeout(&err) {
        ErrorKind::Timeout
    } else if err.is_connect() {
        ErrorKind::Transport
    } else if err.is_builder() {
        ErrorKind::InvalidRequest
    } else if err.is_body() || err.is_decode() {
        ErrorKind::Body
    } else {
        ErrorKind::Transport
    };
    wrap_reqwest_error(kind, message, err)
}

fn wrap_reqwest_error(kind: ErrorKind, message: &'static str, err: ::reqwest::Error) -> Error {
    // Reqwest's without_url only changes the outer error, and nested causes are immutable.
    let mut cause = err.source();
    while let Some(source) = cause {
        if source
            .downcast_ref::<::reqwest::Error>()
            .is_some_and(|nested| nested.url().is_some())
        {
            return Error::new(kind, message);
        }
        cause = source.source();
    }

    Error::wrap(kind, message, err.without_url())
}
