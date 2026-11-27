use core::fmt;
use core::pin::Pin;
use std::sync::Arc;

use crate::endpoint::{Endpoint, execute_endpoint};
use crate::error::{CallError, Error};
use crate::middleware::{Middleware, Stack};
use crate::transport::Transport;
use crate::{Request, Response};

type BoxFuture<'a> = Pin<Box<dyn Future<Output = Result<Response, Error>> + Send + 'a>>;
#[cfg(feature = "tower")]
pub(crate) type OwnedBoxFuture = Pin<Box<dyn Future<Output = Result<Response, Error>> + Send>>;

trait ErasedTransport: Send + Sync {
    fn send_boxed(&self, request: Request) -> BoxFuture<'_>;
    #[cfg(feature = "tower")]
    fn send_owned(self: Arc<Self>, request: Request) -> OwnedBoxFuture;
}

impl<T: Transport + 'static> ErasedTransport for T {
    fn send_boxed(&self, request: Request) -> BoxFuture<'_> {
        Box::pin(self.send(request))
    }

    #[cfg(feature = "tower")]
    fn send_owned(self: Arc<Self>, request: Request) -> OwnedBoxFuture {
        Box::pin(async move { self.send(request).await })
    }
}

/// Shared, type-erased HTTP client handle (`Arc`-backed).
///
/// Store `Client` in host application state (such as `AppState`) so subsystems and plugins share
/// one underlying connection pool without generic type parameters. Cloning a `Client` is an `O(1)`
/// reference-count increment, and [`Client::with`] derives a scoped child `Client` with additional
/// [`Middleware`] (such as plugin-specific [`BaseUrl`](crate::BaseUrl) and authentication) while
/// still routing through the shared underlying pool.
#[derive(Clone)]
pub struct Client(Arc<dyn ErasedTransport>);

impl Client {
    /// Wraps any [`Transport`] into a shared, type-erased `Client`.
    #[must_use]
    pub fn new<T: Transport + 'static>(transport: T) -> Self {
        match crate::body::try_downcast::<Self, T>(transport) {
            Ok(existing) => existing,
            Err(transport) => Self(Arc::new(transport)),
        }
    }

    /// Returns a derived `Client` with `middleware` wrapping this client.
    ///
    /// Middleware added last runs first: `client.with(auth).with(base_url)` resolves `base_url`
    /// before `auth` inspects the destination host and injects credentials.
    ///
    /// Each `Client::with` call adds a dynamically-dispatched layer around an already type-erased
    /// `Client`. When wrapping a concrete [`Transport`] up front, prefer composing static [`Stack`]
    /// layers via [`Transport::with`] before calling [`Client::new`] (for example
    /// `Client::new(transport.with(auth).with(base_url))`) so the entire stack shares one
    /// allocation per request.
    #[must_use]
    pub fn with<M: Middleware + 'static>(self, middleware: M) -> Self {
        Self(Arc::new(Stack::new(middleware, self)))
    }

    #[cfg(feature = "tower")]
    pub(crate) fn send_owned(&self, request: Request) -> OwnedBoxFuture {
        Arc::clone(&self.0).send_owned(request)
    }

    /// Sends a raw HTTP [`Request`] and returns the [`Response`].
    pub fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send {
        self.0.send_boxed(request)
    }

    /// Executes a Sans-IO [`Endpoint`] on this client, enforcing [`Endpoint::max_response_bytes`].
    pub fn execute<'a, E>(
        &'a self,
        endpoint: &'a E,
    ) -> impl Future<Output = Result<E::Output, CallError<E::Error>>> + Send + 'a
    where
        E: Endpoint + Sync + ?Sized,
    {
        execute_endpoint(self, endpoint)
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Client")
    }
}

impl Transport for Client {
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send {
        self.0.send_boxed(request)
    }
}
