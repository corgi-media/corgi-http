//! Bidirectional adapters between [`Transport`] and [`tower_service::Service`].
//!
//! # Readiness and error semantics
//!
//! - [`ServiceTransport`] clones the inner `Service` per request and performs `poll_ready`
//!   immediately followed by `call` on **that same cloned instance**, preserving Tower's readiness
//!   contract across concurrent requests.
//! - [`ServiceTransport`] accepts `S::Error: Into<BoxError>` and `B::Error: Into<BoxError>` (such
//!   as `tower::timeout::Timeout`). Existing [`Error`] values are unboxed intact, and typed timeout
//!   causes (such as [`std::io::ErrorKind::TimedOut`]) map to [`ErrorKind::Timeout`]. Because the
//!   `tower` feature depends only on runtime-free `tower-service`, `tower::timeout::error::Elapsed`
//!   has no typed marker here and maps to [`ErrorKind::Transport`] with the original `Elapsed`
//!   preserved in [`Error::source`](core::error::Error::source) for [`Error::downcast_ref`].
//! - [`TransportService`] reports `Poll::Ready(Ok(()))` unconditionally in `poll_ready` because
//!   [`Transport::send`] expresses concurrency and backpressure inside the returned future rather
//!   than via pre-flight readiness polling.

use core::any::Any;
use core::future::poll_fn;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::sync::Arc;

use bytes::Bytes;
use http_body::Body as HttpBody;
use tower_service::Service;

use crate::body::Body;
use crate::error::{BoxError, Error, ErrorKind};
use crate::transport::Transport;
use crate::{Client, Request, Response};

/// Adapts a clonable [`tower_service::Service`] into a [`Transport`].
#[derive(Debug, Clone)]
pub struct ServiceTransport<S> {
    service: S,
}

impl<S> ServiceTransport<S> {
    /// Wraps `service` as a [`Transport`].
    #[must_use]
    pub fn new(service: S) -> Self {
        Self { service }
    }
}

impl<S, B> Transport for ServiceTransport<S>
where
    S: Service<Request, Response = http::Response<B>> + Clone + Send + Sync,
    S::Future: Send,
    S::Error: Into<BoxError>,
    B: HttpBody<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send {
        let mut service = self.service.clone();
        async move {
            poll_fn(|cx| service.poll_ready(cx)).await.map_err(|err| {
                Error::from_boxed(
                    err.into(),
                    ErrorKind::Transport,
                    "tower service not ready",
                    "tower service timed out",
                )
            })?;
            let response = service.call(request).await.map_err(|err| {
                Error::from_boxed(
                    err.into(),
                    ErrorKind::Transport,
                    "tower service call failed",
                    "tower service timed out",
                )
            })?;
            Ok(response.map(Body::new))
        }
    }
}

/// Adapts a [`Transport`] into a [`tower_service::Service`].
#[derive(Debug)]
pub struct TransportService<T> {
    transport: Arc<T>,
}

impl<T> TransportService<T> {
    /// Wraps `transport` as a [`tower_service::Service`].
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self {
            transport: Arc::new(transport),
        }
    }
}

impl<T> Clone for TransportService<T> {
    fn clone(&self) -> Self {
        Self {
            transport: Arc::clone(&self.transport),
        }
    }
}

type ServiceFuture = Pin<Box<dyn Future<Output = Result<Response, Error>> + Send>>;

impl<T: Transport + 'static> Service<Request> for TransportService<T> {
    type Response = Response;
    type Error = Error;
    type Future = ServiceFuture;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let inner: &T = &self.transport;
        if let Some(client) = (inner as &dyn Any).downcast_ref::<Client>() {
            return client.send_owned(request);
        }
        let transport = Arc::clone(&self.transport);
        Box::pin(async move { transport.send(request).await })
    }
}
