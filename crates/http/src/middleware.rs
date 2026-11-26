use crate::error::Error;
use crate::transport::Transport;
use crate::{Request, Response};

/// Wraps a [`Transport`] to inspect, transform, or short-circuit requests and responses.
///
/// Because [`Request`], [`Response`], and [`Error`] are concrete types, a single `Middleware`
/// implementation composes with every [`Transport`] and can fail directly with [`Error`] (using
/// [`ErrorKind::InvalidRequest`](crate::ErrorKind::InvalidRequest),
/// [`ErrorKind::Auth`](crate::ErrorKind::Auth), or
/// [`ErrorKind::Middleware`](crate::ErrorKind::Middleware)) without nested error type parameters.
pub trait Middleware: Send + Sync {
    /// Handles `request`, optionally delegating to `next`.
    fn handle<T: Transport>(
        &self,
        request: Request,
        next: &T,
    ) -> impl Future<Output = Result<Response, Error>> + Send;
}

/// Static composition of a [`Middleware`] around an inner [`Transport`], built via
/// [`Transport::with`].
#[derive(Debug, Clone)]
pub struct Stack<M, T> {
    middleware: M,
    inner: T,
}

impl<M, T> Stack<M, T> {
    pub(crate) fn new(middleware: M, inner: T) -> Self {
        Self { middleware, inner }
    }
}

impl<M, T> Transport for Stack<M, T>
where
    M: Middleware,
    T: Transport,
{
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send {
        self.middleware.handle(request, &self.inner)
    }
}
