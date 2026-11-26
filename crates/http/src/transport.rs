use std::sync::Arc;

use crate::endpoint::{Endpoint, execute_endpoint};
use crate::error::{CallError, Error};
use crate::middleware::{Middleware, Stack};
use crate::{Request, Response};

/// Executes an HTTP request and returns the resulting response.
///
/// Return HTTP responses as `Ok(Response)` regardless of status. [`Endpoint::parse`] interprets
/// the status for typed calls. Underlying clients control their own retries and redirects.
/// Application-level retries can be added through [`Middleware`].
pub trait Transport: Send + Sync {
    /// Sends `request` and returns the response headers and [`Body`](crate::Body).
    ///
    /// By the time `request` reaches an underlying network client, its URI must be absolute.
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send;

    /// Executes a Sans-IO [`Endpoint`] against this transport: builds the request, sends it,
    /// buffers up to [`Endpoint::max_response_bytes`], and parses the response.
    fn execute<'a, E>(
        &'a self,
        endpoint: &'a E,
    ) -> impl Future<Output = Result<E::Output, CallError<E::Error>>> + Send + 'a
    where
        E: Endpoint + Sync + ?Sized,
    {
        execute_endpoint(self, endpoint)
    }

    /// Wraps this transport in `middleware` using static dispatch.
    ///
    /// Middleware added last runs first: in `transport.with(auth).with(base_url)`, an incoming
    /// request passes through `base_url`, then `auth`, then `transport`.
    fn with<M>(self, middleware: M) -> Stack<M, Self>
    where
        Self: Sized,
        M: Middleware,
    {
        Stack::new(middleware, self)
    }
}

impl<T: Transport + ?Sized> Transport for &T {
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send {
        (**self).send(request)
    }
}

impl<T: Transport + ?Sized> Transport for Arc<T> {
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send {
        (**self).send(request)
    }
}
