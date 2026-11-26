//! Minimal handwritten `Request` example against `http://httpbin.org` (without `macros`).
//!
//! Run with:
//! `cargo run -p corgi-http --example request --features json,reqwest`

use corgi_http::http::header::CONTENT_TYPE;
use corgi_http::{BaseUrl, Body, Client, Request, ResponseExt, UriBuilder};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct Movie {
    title: String,
}

#[derive(Debug, Deserialize)]
struct Anything {
    method: String,
    url: String,
    json: Movie,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn core::error::Error>> {
    let client = Client::new(reqwest::Client::new()).with(BaseUrl::new("http://httpbin.org")?);
    let request = Request::post(
        UriBuilder::new("/anything/")
            .segment("movies")
            .query_opt("lang", Some("zh-CN")),
    )
    .header(CONTENT_TYPE, "application/json")
    .body(Body::json(&Movie {
        title: "Arrival".into(),
    })?)?;

    let response = client.send(request).await?;
    if !response.status().is_success() {
        return Err(format!("unexpected HTTP status {}", response.status()).into());
    }
    let resp: Anything = response.json().await?;
    println!("{} {} (title: {})", resp.method, resp.url, resp.json.title);
    Ok(())
}
