#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast by panicking"
)]
//! End-to-end loopback tests exercising shared `AppState` `Client` across independent plugins,
//! direct `reqwest::Client` and `hyper` legacy `Client`, `!Sync`/`!Unpin` streaming uploads, and
//! `tower` adapters without external network access.

use core::convert::Infallible;
use core::fmt;
use core::marker::PhantomPinned;
use core::pin::Pin;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::task::{Context, Poll};
use std::net::SocketAddr;
use std::sync::Arc;

use corgi_http::bytes::Bytes;
use corgi_http::http::header::{
    AUTHORIZATION, CONTENT_LENGTH, HOST, LOCATION, TRAILER, TRANSFER_ENCODING,
};
use corgi_http::http::{HeaderValue, StatusCode};
use corgi_http::macros::Endpoint;
use corgi_http::tower::{ServiceTransport, TransportService};
use corgi_http::{
    BaseUrl, Body, CallError, Client, Error, ErrorKind, Middleware, Request, Response, ResponseExt,
    Transport,
};
use futures_core::Stream;
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde::Deserialize;
use tokio::net::TcpListener;
use tower_service::Service;

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Echo {
    path: String,
    auth: String,
    body: String,
}

#[derive(Endpoint)]
#[endpoint(GET "/movies/{id}", output = Echo)]
struct GetMovie {
    id: u64,
    #[endpoint(query)]
    lang: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthReject {
    RelativeUri,
    UntrustedHost,
}

impl fmt::Display for AuthReject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RelativeUri => "URI has no authority",
            Self::UntrustedHost => "untrusted authority",
        })
    }
}

impl core::error::Error for AuthReject {}

#[derive(Clone)]
struct PluginAuth {
    expected_host: String,
    token: &'static str,
}

impl Middleware for PluginAuth {
    async fn handle<T: Transport>(
        &self,
        mut request: Request,
        next: &T,
    ) -> Result<Response, Error> {
        let Some(authority) = request.uri().authority() else {
            return Err(Error::wrap(
                ErrorKind::Auth,
                "authentication requires an absolute URI",
                AuthReject::RelativeUri,
            ));
        };
        if authority.host() != self.expected_host {
            return Err(Error::wrap(
                ErrorKind::Auth,
                "refusing to send credentials to untrusted host",
                AuthReject::UntrustedHost,
            ));
        }
        let mut hv = HeaderValue::from_str(&format!("Bearer {}", self.token)).unwrap();
        hv.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, hv);
        next.send(request).await
    }
}

/// Host application state holding one shared connection-pooled `Client`.
#[derive(Clone)]
struct AppState {
    http: Client,
}

/// Self-contained plugin holding its own scoped `Client` derived from `AppState.http` without
/// generic type parameters or `Transport` trait imports at call sites.
struct MetadataPlugin {
    http: Client,
}

impl MetadataPlugin {
    fn new(shared_http: Client, base_url: &str, host: String, token: &'static str) -> Self {
        let http = shared_http
            .with(PluginAuth {
                expected_host: host,
                token,
            })
            .with(BaseUrl::new(base_url).unwrap());
        Self { http }
    }

    async fn fetch_movie(&self, id: u64) -> Echo {
        self.http
            .execute(&GetMovie { id, lang: "zh-CN" })
            .await
            .unwrap()
    }
}

async fn spawn_echo_server() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::clone(&hits);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let call_hits = Arc::clone(&server_hits);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req: http::Request<hyper::body::Incoming>| {
                    let call_hits = Arc::clone(&call_hits);
                    async move {
                        call_hits.fetch_add(1, Ordering::SeqCst);
                        if req.uri().path() == "/redirect" {
                            return Ok(http::Response::builder()
                                .status(StatusCode::FOUND)
                                .header(LOCATION, "/")
                                .body(Full::new(Bytes::new()))
                                .unwrap());
                        }
                        let path = req
                            .uri()
                            .path_and_query()
                            .map_or("", http::uri::PathAndQuery::as_str)
                            .to_owned();
                        let auth = req
                            .headers()
                            .get(AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_owned();
                        let host = req.headers().get(HOST).cloned();
                        let len = req.headers().get(CONTENT_LENGTH).cloned();
                        let te = req.headers().get(TRANSFER_ENCODING).cloned();
                        let collected = req.into_body().collect().await.unwrap();
                        let trailers = collected.trailers();
                        let checksum = trailers.and_then(|t| t.get("x-checksum")).cloned();
                        let body_bytes = collected.to_bytes();
                        let body = String::from_utf8_lossy(&body_bytes).into_owned();
                        let payload = serde_json::json!({
                            "path": path,
                            "auth": auth,
                            "body": body,
                        })
                        .to_string();
                        let mut response = http::Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "application/json")
                            .body(Full::new(Bytes::from(payload)))
                            .unwrap();
                        if let Some(host) = host {
                            response.headers_mut().insert("x-echo-host", host);
                        }
                        if let Some(len) = len {
                            response.headers_mut().insert("x-echo-len", len);
                        }
                        if let Some(te) = te {
                            response.headers_mut().insert("x-echo-te", te);
                        }
                        if let Some(checksum) = checksum {
                            response.headers_mut().insert("x-echo-checksum", checksum);
                        }
                        Ok::<_, Infallible>(response)
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    (addr, hits)
}

#[tokio::test]
async fn base_url_uses_resolved_authority_as_host_on_the_wire() {
    let (addr, _) = spawn_echo_server().await;
    let base_url = BaseUrl::new(format!("http://{addr}/v3")).unwrap();
    let request = || {
        Request::get("/movies/550")
            .header(HOST, "stale.example")
            .body(Body::empty())
            .unwrap()
    };

    let reqwest = reqwest::Client::builder().no_proxy().build().unwrap();
    let hyper: HyperClient<HttpConnector, Body> =
        HyperClient::builder(TokioExecutor::new()).build(HttpConnector::new());
    let expected_host = addr.to_string();
    let response = reqwest
        .with(base_url.clone())
        .send(request())
        .await
        .unwrap();
    assert_eq!(response.headers()["x-echo-host"], expected_host.as_str());
    let response = hyper.with(base_url).send(request()).await.unwrap();
    assert_eq!(response.headers()["x-echo-host"], expected_host.as_str());
}

#[tokio::test]
async fn app_state_client_is_shared_cleanly_across_plugins_and_transports() {
    let (addr, hits) = spawn_echo_server().await;
    let raw_reqwest = reqwest::Client::builder().no_proxy().build().unwrap();
    let state = AppState {
        http: Client::new(raw_reqwest.clone()),
    };

    // Two independent plugins share `state.http`'s connection pool with isolated BaseUrl + Auth.
    let tmdb_plugin = MetadataPlugin::new(
        state.http.clone(),
        &format!("http://{addr}/tmdb/v3/"),
        addr.ip().to_string(),
        "tmdb-secret",
    );
    let other_plugin = MetadataPlugin::new(
        state.http.clone(),
        &format!("http://{addr}/other/v1"),
        addr.ip().to_string(),
        "other-secret",
    );

    assert_eq!(
        tmdb_plugin.fetch_movie(550).await,
        Echo {
            path: "/tmdb/v3/movies/550?lang=zh-CN".into(),
            auth: "Bearer tmdb-secret".into(),
            body: String::new(),
        }
    );
    assert_eq!(
        other_plugin.fetch_movie(42).await,
        Echo {
            path: "/other/v1/movies/42?lang=zh-CN".into(),
            auth: "Bearer other-secret".into(),
            body: String::new(),
        }
    );

    // Direct Hyper legacy Client runs the identical endpoint and static middleware stack.
    let hyper_client: HyperClient<HttpConnector, Body> =
        HyperClient::builder(TokioExecutor::new()).build(HttpConnector::new());
    let hyper_stack = hyper_client
        .with(PluginAuth {
            expected_host: addr.ip().to_string(),
            token: "hyper-secret",
        })
        .with(BaseUrl::new(format!("http://{addr}/v3")).unwrap());
    assert_eq!(
        hyper_stack
            .execute(&GetMovie {
                id: 7,
                lang: "en-US"
            })
            .await
            .unwrap()
            .auth,
        "Bearer hyper-secret"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    // Missing BaseUrl or untrusted destination fails in middleware before touching network.
    let unrooted = state.http.clone().with(PluginAuth {
        expected_host: addr.ip().to_string(),
        token: "secret",
    });
    match unrooted
        .execute(&GetMovie {
            id: 1,
            lang: "en-US",
        })
        .await
        .unwrap_err()
    {
        CallError::Http(err) => {
            assert_eq!(err.kind(), ErrorKind::Auth);
            assert_eq!(
                err.downcast_ref::<AuthReject>(),
                Some(&AuthReject::RelativeUri)
            );
        }
        other => panic!("expected auth rejection, got {other:?}"),
    }
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

struct CellPinnedStream {
    step: core::cell::Cell<u8>,
    _pinned: PhantomPinned,
}

impl Stream for CellPinnedStream {
    type Item = Result<&'static [u8], Infallible>;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = self.as_ref().get_ref().step.get() + 1;
        self.as_ref().get_ref().step.set(next);
        match next {
            1 => Poll::Ready(Some(Ok(b"hello "))),
            2 => Poll::Ready(Some(Ok(b"stream"))),
            _ => Poll::Ready(None),
        }
    }
}

#[tokio::test]
async fn erased_client_streams_non_sync_non_unpin_uploads_and_classifies_connect_errors() {
    let (addr, _) = spawn_echo_server().await;
    let client = Client::new(reqwest::Client::builder().no_proxy().build().unwrap());

    // Streaming upload works directly through the type-erased AppState `Client`!
    let stream_body = Body::from_stream(CellPinnedStream {
        step: core::cell::Cell::new(0),
        _pinned: PhantomPinned,
    });
    let req = Request::post(format!("http://{addr}/upload"))
        .body(stream_body)
        .unwrap();
    let echoed: Echo = client.send(req).await.unwrap().json().await.unwrap();
    assert_eq!(echoed.body, "hello stream");

    struct ExactTrailerBody {
        step: u8,
    }

    impl http_body::Body for ExactTrailerBody {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            self.step += 1;
            match self.step {
                1 => {
                    let data = Bytes::from_static(b"abc");
                    Poll::Ready(Some(Ok(http_body::Frame::data(data))))
                }
                2 => {
                    let mut trailers = corgi_http::http::HeaderMap::new();
                    trailers.insert("x-checksum", HeaderValue::from_static("crc32-ok"));
                    Poll::Ready(Some(Ok(http_body::Frame::trailers(trailers))))
                }
                _ => Poll::Ready(None),
            }
        }

        fn is_end_stream(&self) -> bool {
            self.step >= 2
        }

        fn size_hint(&self) -> http_body::SizeHint {
            let len = if self.step == 0 { 3 } else { 0 };
            http_body::SizeHint::with_exact(len)
        }
    }

    let raw_hyper: HyperClient<HttpConnector, Body> =
        HyperClient::builder(TokioExecutor::new()).build(HttpConnector::new());
    let hyper_client = Client::new(raw_hyper);
    for transport in [&client, &hyper_client] {
        let sized_req = Request::post(format!("http://{addr}/sized"))
            .body(Body::new(Full::new(Bytes::from_static(b"sized-upload"))))
            .unwrap();
        let sized_resp = transport.send(sized_req).await.unwrap();
        assert_eq!(sized_resp.headers()["x-echo-len"], "12");
        assert!(sized_resp.headers().get("x-echo-te").is_none());
        let sized_echo: Echo = sized_resp.json().await.unwrap();
        assert_eq!(sized_echo.body, "sized-upload");

        let trailer_req = Request::post(format!("http://{addr}/trailers"))
            .header(TRAILER, "x-checksum")
            .body(Body::new(ExactTrailerBody { step: 0 }))
            .unwrap();
        let trailer_resp = transport.send(trailer_req).await.unwrap();
        assert!(trailer_resp.headers().get("x-echo-len").is_none());
        assert_eq!(trailer_resp.headers()["x-echo-te"], "chunked");
        assert_eq!(trailer_resp.headers()["x-echo-checksum"], "crc32-ok");
        let trailer_echo: Echo = trailer_resp.json().await.unwrap();
        assert_eq!(trailer_echo.body, "abc");
    }

    let inspect_svc = tower::service_fn(|mut req: Request| async move {
        req.headers_mut().remove(TRAILER);
        let exact = http_body::Body::size_hint(req.body()).exact();
        assert_eq!(exact, Some(3));
        Ok::<_, Infallible>(
            http::Response::builder()
                .status(StatusCode::OK)
                .body(Body::empty())
                .unwrap(),
        )
    });
    let tower_req = Request::post("http://example.invalid/trailers")
        .header(TRAILER, "x-checksum")
        .body(Body::new(ExactTrailerBody { step: 0 }))
        .unwrap();
    let tower_client = ServiceTransport::new(inspect_svc);
    tower_client.send(tower_req).await.unwrap();

    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);
    let key = "connection-test-key";
    let dead_req = Request::get(format!("http://{dead_addr}/gone?api_key={key}"))
        .body(Body::empty())
        .unwrap();
    let conn_err = client.send(dead_req).await.unwrap_err();
    assert_eq!(conn_err.kind(), ErrorKind::Transport);
    assert!(!format!("{conn_err:?}").contains(key));
    let source = conn_err.downcast_ref::<reqwest::Error>().unwrap();
    assert!(source.is_connect());
    assert!(source.url().is_none());
    assert!(!source.to_string().contains(key));
}

#[tokio::test]
async fn reqwest_redirect_errors_hide_nested_urls() {
    let (addr, _) = spawn_echo_server().await;
    let key = "redirect-test-key";
    let redirect_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        let cause = redirect_client
            .get(format!("mailto:test@example.org?api_key={key}"))
            .build()
            .unwrap_err();
        assert!(cause.url().is_some());
        attempt.error(cause)
    });
    let client = Client::new(
        reqwest::Client::builder()
            .no_proxy()
            .redirect(policy)
            .build()
            .unwrap(),
    );
    let request = Request::get(format!("http://{addr}/redirect"))
        .body(Body::empty())
        .unwrap();
    let error = client.send(request).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert!(!format!("{error:?}").contains(key));
    assert!(core::error::Error::source(&error).is_none());
}

async fn read_request_line(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
    use tokio::io::AsyncReadExt;

    let mut buf = Vec::with_capacity(256);
    let mut chunk = [0u8; 256];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 4096 {
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let line_end = buf
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(buf.len());
    buf.truncate(line_end);
    buf
}

async fn spawn_partial_body_server() -> SocketAddr {
    use tokio::io::AsyncWriteExt;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let request_line = read_request_line(&mut socket).await;
                if request_line.starts_with(b"GET /stall-headers ")
                    || request_line.starts_with(b"GET /stall-headers?")
                {
                    core::future::pending::<()>().await;
                }
                let is_truncate = request_line.starts_with(b"GET /truncate ")
                    || request_line.starts_with(b"GET /truncate?");
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nx-stage: headers-received\r\ncontent-length: 64\r\n\r\npart",
                    )
                    .await;
                let _ = socket.flush().await;
                if is_truncate {
                    let _ = socket.shutdown().await;
                } else {
                    core::future::pending::<()>().await;
                }
            });
        }
    });

    addr
}

fn assert_error_chain_redacts(err: &(dyn core::error::Error + 'static), secret: &str) {
    assert!(!format!("{err:?}").contains(secret));
    assert!(!err.to_string().contains(secret));
    let mut current = err.source();
    while let Some(cause) = current {
        assert!(!format!("{cause:?}").contains(secret));
        assert!(!cause.to_string().contains(secret));
        current = cause.source();
    }
}

#[tokio::test]
async fn reqwest_body_stream_errors_classify_timeout_and_hide_urls() {
    use core::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let addr = spawn_partial_body_server().await;
    let key = "body-stream-test-key";

    // 1. Truncated response body after confirmed headers maps to `ErrorKind::Body` and strips URL,
    //    bounded by an explicit test-level deadline.
    let client = Client::new(reqwest::Client::builder().no_proxy().build().unwrap());
    let trunc_err = tokio::time::timeout(Duration::from_secs(5), async {
        let trunc_req = Request::get(format!("http://{addr}/truncate?api_key={key}"))
            .body(Body::empty())
            .unwrap();
        let trunc_resp = client.send(trunc_req).await.unwrap();
        assert_eq!(trunc_resp.status(), StatusCode::OK);
        assert_eq!(trunc_resp.headers()["x-stage"], "headers-received");
        trunc_resp.bytes().await.unwrap_err()
    })
    .await
    .expect("truncate exchange must complete before deadline");
    assert_eq!(trunc_err.kind(), ErrorKind::Body);
    assert_error_chain_redacts(&trunc_err, key);
    let source = trunc_err.downcast_ref::<reqwest::Error>().unwrap();
    assert!(source.url().is_none());

    // Segmented TCP writes on the request line still match `/truncate` and close cleanly.
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut raw_stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        raw_stream.write_all(b"GET ").await.unwrap();
        raw_stream.flush().await.unwrap();
        tokio::task::yield_now().await;
        raw_stream
            .write_all(
                format!("/truncate?api_key={key} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes(),
            )
            .await
            .unwrap();
        let mut raw_resp = Vec::new();
        raw_stream.read_to_end(&mut raw_resp).await.unwrap();
        assert!(raw_resp.ends_with(b"\r\n\r\npart"));
    })
    .await
    .expect("segmented truncate request must close without stalling");

    // 2. Total timeout and read timeout after confirmed headers map to `ErrorKind::Timeout`.
    for raw_client in [
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap(),
        reqwest::Client::builder()
            .no_proxy()
            .read_timeout(Duration::from_millis(250))
            .build()
            .unwrap(),
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_millis(250))
            .build()
            .unwrap(),
    ] {
        let stall_err = tokio::time::timeout(Duration::from_secs(5), async {
            let client = Client::new(raw_client);
            let stall_req = Request::get(format!("http://{addr}/stall?api_key={key}"))
                .body(Body::empty())
                .unwrap();
            let stall_resp = client.send(stall_req).await.unwrap();
            assert_eq!(stall_resp.status(), StatusCode::OK);
            assert_eq!(stall_resp.headers()["x-stage"], "headers-received");
            stall_resp.bytes().await.unwrap_err()
        })
        .await
        .expect("stall timeout case must complete before test deadline");
        assert_eq!(stall_err.kind(), ErrorKind::Timeout);
        assert_eq!(stall_err.to_string(), "body stream timed out");
        assert_error_chain_redacts(&stall_err, key);
    }

    // 3. Direct `http::Response<reqwest::Body>::map(Body::new)` also classifies post-header read
    //    timeout after headers are confirmed.
    let direct_err = tokio::time::timeout(Duration::from_secs(5), async {
        let direct_raw = reqwest::Client::builder()
            .no_proxy()
            .read_timeout(Duration::from_millis(250))
            .build()
            .unwrap()
            .get(format!("http://{addr}/stall?api_key={key}"))
            .send()
            .await
            .unwrap();
        let http_resp: http::Response<reqwest::Body> = direct_raw.into();
        assert_eq!(http_resp.status(), StatusCode::OK);
        assert_eq!(http_resp.headers()["x-stage"], "headers-received");
        http_resp.map(Body::new).bytes().await.unwrap_err()
    })
    .await
    .expect("direct stall timeout case must complete before test deadline");
    assert_eq!(direct_err.kind(), ErrorKind::Timeout);
    assert_eq!(direct_err.to_string(), "body stream timed out");
    assert_error_chain_redacts(&direct_err, key);

    // 4. Pre-header transport timeout maps to `ErrorKind::Timeout` with transport timeout message.
    let pre_header_err = tokio::time::timeout(Duration::from_secs(5), async {
        let client = Client::new(
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(250))
                .build()
                .unwrap(),
        );
        let req = Request::get(format!("http://{addr}/stall-headers?api_key={key}"))
            .body(Body::empty())
            .unwrap();
        client.send(req).await.unwrap_err()
    })
    .await
    .expect("pre-header timeout case must complete before test deadline");
    assert_eq!(pre_header_err.kind(), ErrorKind::Timeout);
    assert_eq!(pre_header_err.to_string(), "reqwest transport timed out");
    assert_error_chain_redacts(&pre_header_err, key);
}

#[tokio::test]
async fn tower_service_and_transport_round_trip_with_readiness() {
    #[derive(Clone, Default)]
    struct ReadyCheckedService {
        ready_polled: bool,
    }

    #[derive(Debug)]
    struct NotPolledReady;
    impl fmt::Display for NotPolledReady {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("call invoked without poll_ready")
        }
    }
    impl core::error::Error for NotPolledReady {}

    impl Service<Request> for ReadyCheckedService {
        type Response = Response;
        type Error = NotPolledReady;
        type Future = Pin<Box<dyn Future<Output = Result<Response, NotPolledReady>> + Send>>;

        fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            self.ready_polled = true;
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _req: Request) -> Self::Future {
            let was_ready = self.ready_polled;
            self.ready_polled = false;
            Box::pin(async move {
                if !was_ready {
                    return Err(NotPolledReady);
                }
                Ok(http::Response::builder()
                    .status(StatusCode::ACCEPTED)
                    .body(Body::from("tower-ok"))
                    .unwrap())
            })
        }
    }

    let transport = ServiceTransport::new(ReadyCheckedService::default());
    let mut service = TransportService::new(transport);
    let req = Request::get("http://example.invalid/ping")
        .body(Body::empty())
        .unwrap();
    core::future::poll_fn(|cx| service.poll_ready(cx))
        .await
        .unwrap();
    let resp = service.call(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    assert_eq!(resp.text().await.unwrap(), "tower-ok");

    let raw_svc = ReadyCheckedService::default();
    let base_url = BaseUrl::new("http://example.invalid/v1").unwrap();
    let erased = Client::new(ServiceTransport::new(raw_svc).with(base_url));
    let mut erased_service = TransportService::new(erased);
    let rel_req = Request::get("/ping").body(Body::empty()).unwrap();
    core::future::poll_fn(|cx| erased_service.poll_ready(cx))
        .await
        .unwrap();
    let erased_resp = erased_service.call(rel_req).await.unwrap();
    assert_eq!(erased_resp.status(), StatusCode::ACCEPTED);
    assert_eq!(erased_resp.text().await.unwrap(), "tower-ok");
}

#[tokio::test]
async fn tower_timeout_typed_io_timeout_and_wrapped_reqwest_url_redaction() {
    use core::time::Duration;
    use tower::timeout::Timeout;

    #[derive(Debug)]
    struct Wrapped<E>(E);
    impl<E: fmt::Display> fmt::Display for Wrapped<E> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("outer wrapper error")
        }
    }
    impl<E: core::error::Error + 'static> core::error::Error for Wrapped<E> {
        fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    // 1. Real `tower::timeout::Timeout` (`Error = tower::BoxError`) compiles with `ServiceTransport`.
    //    Without a runtime-coupled `tower` timeout dependency, `Elapsed` maps to `Transport` while
    //    preserving `Elapsed` in `source()` for `downcast_ref`.
    let slow_svc = tower::service_fn(|_req: Request| async {
        core::future::pending::<()>().await;
        Ok::<_, Infallible>(
            http::Response::builder()
                .status(StatusCode::OK)
                .body(Body::empty())
                .unwrap(),
        )
    });
    let timed_client = Client::new(ServiceTransport::new(Timeout::new(
        slow_svc,
        Duration::from_millis(30),
    )));
    let req = Request::get("http://example.invalid/slow")
        .body(Body::empty())
        .unwrap();
    let tower_elapsed_err = timed_client.send(req).await.unwrap_err();
    assert_eq!(tower_elapsed_err.kind(), ErrorKind::Transport);
    assert_eq!(tower_elapsed_err.to_string(), "tower service call failed");
    assert!(
        tower_elapsed_err
            .downcast_ref::<tower::timeout::error::Elapsed>()
            .is_some()
    );

    // 2. Existing `corgi_http::Error` (kind + cause) boxed by `Timeout` is preserved verbatim.
    struct AuthFailTransport;
    impl Transport for AuthFailTransport {
        async fn send(&self, _request: Request) -> Result<Response, Error> {
            Err(Error::wrap(
                ErrorKind::Auth,
                "missing credentials",
                AuthReject::UntrustedHost,
            ))
        }
    }
    let wrapped_auth = Client::new(ServiceTransport::new(Timeout::new(
        TransportService::new(AuthFailTransport),
        Duration::from_secs(1),
    )));
    let auth_req = Request::get("http://example.invalid/protected")
        .body(Body::empty())
        .unwrap();
    let auth_err = wrapped_auth.send(auth_req).await.unwrap_err();
    assert_eq!(auth_err.kind(), ErrorKind::Auth);
    assert_eq!(auth_err.to_string(), "missing credentials");
    assert_eq!(
        auth_err.downcast_ref::<AuthReject>(),
        Some(&AuthReject::UntrustedHost)
    );

    // 3. Direct and `io::Error::other`-wrapped `TimedOut` map to `ErrorKind::Timeout`; lookalike
    //    text errors are never misclassified.
    #[derive(Debug)]
    struct Elapsed(());
    impl fmt::Display for Elapsed {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("request timed out")
        }
    }
    impl core::error::Error for Elapsed {}

    for use_other in [false, true] {
        let svc = tower::service_fn(move |_req: Request| async move {
            let base = std::io::Error::from(std::io::ErrorKind::TimedOut);
            let err: tower::BoxError = if use_other {
                Box::new(std::io::Error::other(base))
            } else {
                Box::new(base)
            };
            Err::<Response, _>(err)
        });
        let c = Client::new(ServiceTransport::new(svc));
        let r = Request::get("http://example.invalid/io-timeout")
            .body(Body::empty())
            .unwrap();
        let e = c.send(r).await.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Timeout);
        assert_eq!(e.to_string(), "tower service timed out");
    }

    let lookalike_svc = tower::service_fn(|_req: Request| async {
        let err: tower::BoxError = Box::new(Elapsed(()));
        Err::<Response, _>(err)
    });
    let lookalike_err = Client::new(ServiceTransport::new(lookalike_svc))
        .send(
            Request::get("http://example.invalid/lookalike")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(lookalike_err.kind(), ErrorKind::Transport);
    assert!(lookalike_err.downcast_ref::<Elapsed>().is_some());

    // 4. Wrapped `reqwest::Error` carrying a URL is redacted in both `ServiceTransport` and `Body`,
    //    while safe causes without a URL remain downcastable.
    let secret = "wrapped-reqwest-secret";
    let builder_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let make_url_reqwest_err = || {
        let err = builder_client
            .get(format!("mailto:user@example.org?api_key={secret}"))
            .build()
            .unwrap_err();
        assert!(err.url().is_some());
        err
    };

    let wrapped_url_svc = tower::service_fn({
        let builder_client = builder_client.clone();
        move |_req: Request| {
            let err = builder_client
                .get(format!("mailto:user@example.org?api_key={secret}"))
                .build()
                .unwrap_err();
            async move { Err::<Response, tower::BoxError>(Box::new(Wrapped(err))) }
        }
    });
    let svc_err = Client::new(ServiceTransport::new(wrapped_url_svc))
        .send(
            Request::get("http://example.invalid/wrapped")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(svc_err.kind(), ErrorKind::Transport);
    assert_eq!(svc_err.to_string(), "tower service call failed");
    assert_error_chain_redacts(&svc_err, secret);
    assert!(core::error::Error::source(&svc_err).is_none());

    struct SingleErrBody<E>(Option<E>);
    impl<E: Into<corgi_http::BoxError> + Unpin> http_body::Body for SingleErrBody<E> {
        type Data = Bytes;
        type Error = E;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            Poll::Ready(self.0.take().map(Err))
        }
    }

    let body_wrapped_err = Body::new(SingleErrBody(Some(Wrapped(make_url_reqwest_err()))))
        .bytes()
        .await
        .unwrap_err();
    assert_eq!(body_wrapped_err.kind(), ErrorKind::Body);
    assert_eq!(body_wrapped_err.to_string(), "body stream failed");
    assert_error_chain_redacts(&body_wrapped_err, secret);
    assert!(core::error::Error::source(&body_wrapped_err).is_none());

    let io_other_url_err = Body::new(SingleErrBody(Some(std::io::Error::other(
        make_url_reqwest_err(),
    ))))
    .bytes()
    .await
    .unwrap_err();
    assert_eq!(io_other_url_err.kind(), ErrorKind::Body);
    assert_error_chain_redacts(&io_other_url_err, secret);
    assert!(core::error::Error::source(&io_other_url_err).is_none());

    let safe_wrapped = Body::new(SingleErrBody(Some(Wrapped(
        make_url_reqwest_err().without_url(),
    ))))
    .bytes()
    .await
    .unwrap_err();
    assert_eq!(safe_wrapped.kind(), ErrorKind::Body);
    assert!(
        safe_wrapped
            .downcast_ref::<Wrapped<reqwest::Error>>()
            .is_some()
    );

    // 5. Causes already wrapped inside `corgi_http::Error` preserve kind and message while
    //    stripping direct `reqwest::Error` URLs or dropping un-redactable nested chains (both on
    //    `Error::wrap` directly and when passed through `Body` / `ServiceTransport`).
    let direct_wrapped = Error::wrap(
        ErrorKind::Middleware,
        "prewrapped direct reqwest",
        make_url_reqwest_err(),
    );
    assert_error_chain_redacts(&direct_wrapped, secret);
    let prewrapped_direct = Body::new(SingleErrBody(Some(direct_wrapped)))
        .bytes()
        .await
        .unwrap_err();
    assert_eq!(prewrapped_direct.kind(), ErrorKind::Middleware);
    assert_eq!(prewrapped_direct.to_string(), "prewrapped direct reqwest");
    assert_error_chain_redacts(&prewrapped_direct, secret);
    let stripped_cause = prewrapped_direct.downcast_ref::<reqwest::Error>().unwrap();
    assert!(stripped_cause.url().is_none());

    let prewrapped_nested = Body::new(SingleErrBody(Some(Error::wrap(
        ErrorKind::Middleware,
        "prewrapped wrapped reqwest",
        Wrapped(make_url_reqwest_err()),
    ))))
    .bytes()
    .await
    .unwrap_err();
    assert_eq!(prewrapped_nested.kind(), ErrorKind::Middleware);
    assert_eq!(prewrapped_nested.to_string(), "prewrapped wrapped reqwest");
    assert_error_chain_redacts(&prewrapped_nested, secret);
    assert!(core::error::Error::source(&prewrapped_nested).is_none());

    let prewrapped_svc = tower::service_fn({
        let builder_client = builder_client.clone();
        move |_req: Request| {
            let err = builder_client
                .get(format!("mailto:user@example.org?api_key={secret}"))
                .build()
                .unwrap_err();
            async move {
                Err::<Response, tower::BoxError>(Box::new(Error::wrap(
                    ErrorKind::Auth,
                    "prewrapped service auth error",
                    Wrapped(err),
                )))
            }
        }
    });
    let prewrapped_svc_err = Client::new(ServiceTransport::new(prewrapped_svc))
        .send(
            Request::get("http://example.invalid/prewrapped")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(prewrapped_svc_err.kind(), ErrorKind::Auth);
    assert_eq!(
        prewrapped_svc_err.to_string(),
        "prewrapped service auth error"
    );
    assert_error_chain_redacts(&prewrapped_svc_err, secret);
    assert!(core::error::Error::source(&prewrapped_svc_err).is_none());

    // 6. Deep alternating `io::Error::other` + wrapper chains visit each layer linearly.
    #[derive(Debug)]
    struct CountingWrapper {
        calls: std::sync::Arc<core::sync::atomic::AtomicUsize>,
        inner: corgi_http::BoxError,
    }
    impl fmt::Display for CountingWrapper {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("counting wrapper")
        }
    }
    impl core::error::Error for CountingWrapper {
        fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
            self.calls
                .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            Some(self.inner.as_ref())
        }
    }

    let source_calls = std::sync::Arc::new(core::sync::atomic::AtomicUsize::new(0));
    let mut deep_chain: corgi_http::BoxError = Box::new(make_url_reqwest_err());
    for _ in 0..6 {
        deep_chain = Box::new(CountingWrapper {
            calls: std::sync::Arc::clone(&source_calls),
            inner: deep_chain,
        });
        deep_chain = Box::new(std::io::Error::other(deep_chain));
    }
    let deep_err = Body::new(SingleErrBody(Some(deep_chain)))
        .bytes()
        .await
        .unwrap_err();
    assert_error_chain_redacts(&deep_err, secret);
    assert!(core::error::Error::source(&deep_err).is_none());
    assert_eq!(
        source_calls.load(core::sync::atomic::Ordering::Relaxed),
        12,
        "6 wrapper layers across timeout check + URL check must each be visited once per pass"
    );
}
