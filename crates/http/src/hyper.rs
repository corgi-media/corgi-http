//! Direct [`Transport`] implementation for [`hyper_util::client::legacy::Client`].

pub use ::hyper_util::client::legacy::Client;

use ::hyper_util::client::legacy::connect::Connect;

use crate::body::Body;
use crate::error::{Error, ErrorKind};
use crate::transport::Transport;
use crate::{Request, Response};

impl<C> Transport for Client<C, Body>
where
    C: Connect + Clone + Send + Sync + 'static,
{
    async fn send(&self, request: Request) -> Result<Response, Error> {
        let response = self
            .request(request)
            .await
            .map_err(|err| Error::wrap(ErrorKind::Transport, "hyper transport failed", err))?;
        Ok(response.map(Body::new))
    }
}
