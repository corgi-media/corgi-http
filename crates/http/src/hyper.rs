//! Direct [`Transport`] implementation for [`hyper_util::client::legacy::Client`].

pub use ::hyper_util::client::legacy::Client;

use ::hyper_util::client::legacy::connect::Connect;

use crate::body::{Body, prepare_h1_trailers};
use crate::error::{Error, ErrorKind, is_timeout_error};
use crate::transport::Transport;
use crate::{Request, Response};

impl<C> Transport for Client<C, Body>
where
    C: Connect + Clone + Send + Sync + 'static,
{
    async fn send(&self, mut request: Request) -> Result<Response, Error> {
        prepare_h1_trailers(&mut request);
        let response = self.request(request).await.map_err(|err| {
            if is_timeout_error(&err) {
                Error::wrap(ErrorKind::Timeout, "hyper transport timed out", err)
            } else {
                Error::wrap(ErrorKind::Transport, "hyper transport failed", err)
            }
        })?;
        Ok(response.map(Body::new))
    }
}
