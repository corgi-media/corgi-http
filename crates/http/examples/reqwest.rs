//! Minimal `reqwest` example against `http://httpbin.org`.
//!
//! `corgi-http` enables no TLS features by default; enable `rustls` or `native-tls` on your
//! application's `reqwest` dependency when connecting to `https://` endpoints.
//!
//! Run with:
//! `cargo run -p corgi-http --example reqwest --features macros,reqwest`

use corgi_http::macros::Endpoint;
use corgi_http::{BaseUrl, Client};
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
    let client = Client::new(reqwest::Client::new()).with(BaseUrl::new("http://httpbin.org")?);
    let resp = client
        .execute(&GetAnything {
            resource: "movies",
            lang: Some("zh-CN"),
        })
        .await?;

    println!("{} {} (origin: {})", resp.method, resp.url, resp.origin);
    Ok(())
}
