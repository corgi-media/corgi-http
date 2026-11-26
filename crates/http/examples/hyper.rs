//! Minimal `hyper` example against `http://httpbin.org`.
//!
//! Uses `HttpConnector` for plain `http://`; wrap the connector with `hyper-rustls` or
//! `hyper-tls` in your application when connecting to `https://` endpoints.
//!
//! Run with:
//! `cargo run -p corgi-http --example hyper --features macros,hyper`

use corgi_http::macros::Endpoint;
use corgi_http::{BaseUrl, Client};
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Anything {
    method: String,
    url: String,
    origin: String,
}

#[derive(Endpoint)]
#[endpoint(GET "/anything/{resource}", output = Anything)]
struct GetAnything<'a> {
    resource: &'a str,
    #[endpoint(query)]
    lang: Option<&'a str>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn core::error::Error>> {
    let hyper = HyperClient::builder(TokioExecutor::new()).build(HttpConnector::new());
    let client = Client::new(hyper).with(BaseUrl::new("http://httpbin.org")?);
    let resp = client
        .execute(&GetAnything {
            resource: "movies",
            lang: Some("zh-CN"),
        })
        .await?;

    println!("{} {} (origin: {})", resp.method, resp.url, resp.origin);
    Ok(())
}
