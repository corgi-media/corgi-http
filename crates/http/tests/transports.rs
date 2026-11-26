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
use corgi_http::http::header::{AUTHORIZATION, HOST, LOCATION};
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
                        let body_bytes = req.into_body().collect().await.unwrap().to_bytes();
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

#[tokio::test]
async fn reqwest_body_stream_errors_classify_timeout_and_hide_urls() {
    use core::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let key = "body-stream-test-key";

    let trunc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trunc_addr = trunc_listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = trunc_listener.accept().await {
            let mut buf = [0u8; 256];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 64\r\n\r\npart")
                .await;
        }
    });

    let client = Client::new(reqwest::Client::builder().no_proxy().build().unwrap());
    let trunc_req = Request::get(format!("http://{trunc_addr}/truncated?api_key={key}"))
        .body(Body::empty())
        .unwrap();
    let trunc_err = client
        .send(trunc_req)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap_err();
    assert_eq!(trunc_err.kind(), ErrorKind::Body);
    assert!(!format!("{trunc_err:?}").contains(key));
    let source = trunc_err.downcast_ref::<reqwest::Error>().unwrap();
    assert!(source.url().is_none());
    assert!(!source.to_string().contains(key));

    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_addr = stall_listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = stall_listener.accept().await {
            let mut buf = [0u8; 256];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 64\r\n\r\npart")
                .await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let timeout_client = Client::new(
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(50))
            .build()
            .unwrap(),
    );
    let stall_req = Request::get(format!("http://{stall_addr}/stall?api_key={key}"))
        .body(Body::empty())
        .unwrap();
    let stall_err = timeout_client
        .send(stall_req)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap_err();
    assert_eq!(stall_err.kind(), ErrorKind::Timeout);
    assert_eq!(stall_err.to_string(), "body stream timed out");
    assert!(!format!("{stall_err:?}").contains(key));

    let read_stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let read_stall_addr = read_stall_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = read_stall_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 64\r\n\r\n",
                    )
                    .await;
                tokio::time::sleep(Duration::from_millis(10)).await;
                let _ = socket.write_all(b"{\"path\":").await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
        }
    });

    for raw_client in [
        reqwest::Client::builder()
            .no_proxy()
            .read_timeout(Duration::from_millis(40))
            .build()
            .unwrap(),
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .read_timeout(Duration::from_millis(40))
            .build()
            .unwrap(),
    ] {
        let client = Client::new(raw_client.clone());
        let req = Request::get(format!(
            "http://{read_stall_addr}/movies/550?lang=en&api_key={key}"
        ))
        .body(Body::empty())
        .unwrap();
        let err = client.send(req).await.unwrap().bytes().await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Timeout);
        assert_eq!(err.to_string(), "body stream timed out");
        assert!(!format!("{err:?}").contains(key));

        // Direct `http::Response<reqwest::Body>::map(Body::new)` also classifies read timeouts.
        let raw_resp = raw_client
            .get(format!("http://{read_stall_addr}/raw?api_key={key}"))
            .send()
            .await
            .unwrap();
        let http_resp: http::Response<reqwest::Body> = raw_resp.into();
        let direct_err = http_resp.map(Body::new).bytes().await.unwrap_err();
        assert_eq!(direct_err.kind(), ErrorKind::Timeout);
        assert_eq!(direct_err.to_string(), "body stream timed out");
        assert!(!format!("{direct_err:?}").contains(key));
    }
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
}

#[tokio::test]
async fn tower_timeout_and_boxed_body_errors_work_with_service_transport() {
    use core::time::Duration;
    use tower::timeout::Timeout;

    // 1. `tower::timeout::Timeout` (`Error = tower::BoxError`) passes directly to `ServiceTransport`
    //    and classifies request timeouts as `ErrorKind::Timeout`.
    let slow_svc = tower::service_fn(|_req: Request| async {
        tokio::time::sleep(Duration::from_secs(5)).await;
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
    let timeout_err = timed_client.send(req).await.unwrap_err();
    assert_eq!(timeout_err.kind(), ErrorKind::Timeout);
    assert_eq!(timeout_err.to_string(), "tower service timed out");
    assert!(
        timeout_err
            .downcast_ref::<tower::timeout::error::Elapsed>()
            .is_some()
    );

    // 2. Inner `corgi_http::Error` boxed into `tower::BoxError` by `Timeout` unboxes back intact.
    struct AuthFailTransport;
    impl Transport for AuthFailTransport {
        async fn send(&self, _request: Request) -> Result<Response, Error> {
            Err(Error::new(ErrorKind::Auth, "missing credentials"))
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

    // 3. Response body with `Error = tower::BoxError` timing out after headers classifies as `Timeout`.
    struct StalledBoxedBody;
    impl http_body::Body for StalledBoxedBody {
        type Data = Bytes;
        type Error = tower::BoxError;

        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            Poll::Ready(Some(Err(Box::new(tower::timeout::error::Elapsed::new()))))
        }
    }

    let body_timeout_svc = tower::service_fn(|_req: Request| async {
        Ok::<_, tower::BoxError>(
            http::Response::builder()
                .status(StatusCode::OK)
                .body(StalledBoxedBody)
                .unwrap(),
        )
    });
    let body_client = Client::new(ServiceTransport::new(body_timeout_svc));
    let body_req = Request::get("http://example.invalid/stream")
        .body(Body::empty())
        .unwrap();
    let body_err = body_client
        .send(body_req)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap_err();
    assert_eq!(body_err.kind(), ErrorKind::Timeout);
    assert_eq!(body_err.to_string(), "body stream timed out");
}
