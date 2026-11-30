#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast by panicking"
)]
//! Offline contract tests verifying zero-boilerplate `#[derive(Endpoint)]`, custom `json::Api`,
//! handwritten/codegen `UriBuilder` + `json::request` parity, and `max_response_bytes`.

use std::collections::BTreeSet;
use std::fmt;

use corgi_http::bytes::Bytes;
use corgi_http::http::{Method, StatusCode};
use corgi_http::json::{self, JsonError, StdApi};
use corgi_http::macros::Endpoint;
use corgi_http::{
    Body, BodyTooLarge, CallError, Client, Endpoint as EndpointTrait, EndpointTemplate, Error,
    ErrorKind, Middleware, Request, Response, ResponseExt, Transport, UriBuilder,
};
use serde::{Deserialize, Serialize};

// 1. Minimal 3-line derived endpoint using default `json::StdApi`.
#[derive(Endpoint)]
#[endpoint(GET "/configuration", output = ())]
struct GetConfig;

#[derive(Endpoint)]
#[endpoint(GET "/item", output = Item)]
struct GetStdItem;

// 2. Minimal handwritten / codegen-emitted endpoint using `UriBuilder` + `json::request`.
struct HandwrittenMovie<'a> {
    id: u64,
    language: Option<&'a str>,
}

impl EndpointTrait for HandwrittenMovie<'_> {
    type Output = Item;
    type Error = JsonError;

    fn request(&self) -> Result<Request, Self::Error> {
        let uri = UriBuilder::new("/movie/")
            .segment(&self.id)
            .query_opt("language", self.language);
        json::request::<StdApi>(Method::GET, uri, None)
    }

    fn parse(&self, response: Response<Bytes>) -> Result<Self::Output, Self::Error> {
        json::parse_response::<StdApi, Item>(response)
    }
}

// 3. Full SDK endpoint with custom `json::Api`, keyword/camelCase path renames, CSV & repeated
//    queries, header, JSON body, and byte limit override.
struct CustomSdkApi;

#[derive(Debug)]
enum SdkError {
    Status(StatusCode, Bytes),
    Json(json::Error),
    Http(corgi_http::http::Error),
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(code, _) => write!(f, "SDK status {code}"),
            Self::Json(_) => f.write_str("SDK JSON failure"),
            Self::Http(_) => f.write_str("SDK HTTP failure"),
        }
    }
}

impl core::error::Error for SdkError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Status(_, _) => None,
            Self::Json(err) => Some(err),
            Self::Http(err) => Some(err),
        }
    }
}

impl json::Api for CustomSdkApi {
    type Error = SdkError;

    fn status_error(response: Response<Bytes>) -> Self::Error {
        SdkError::Status(response.status(), response.into_body())
    }

    fn json_error(error: json::Error) -> Self::Error {
        SdkError::Json(error)
    }

    fn http_error(error: corgi_http::http::Error) -> Self::Error {
        SdkError::Http(error)
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Item {
    id: u64,
    title: String,
}

#[derive(Debug, Serialize)]
struct CreatePayload<'a> {
    title: &'a str,
}

#[derive(Endpoint)]
#[endpoint(
    POST "/catalog/{type}/{movieId}",
    output = Item,
    api = CustomSdkApi,
    max_response_bytes = 32,
)]
struct CreateCatalogItem<'a> {
    #[endpoint(path = "type")]
    kind: &'a str,
    #[endpoint(path = "movieId")]
    movie_id: u64,
    #[endpoint(query)]
    language: Option<&'a str>,
    #[endpoint(query = "include_adult")]
    adult: bool,
    #[endpoint(query_many = "tag")]
    tags: Vec<&'a str>,
    #[endpoint(query_csv = "append_to_response")]
    append: BTreeSet<&'a str>,
    #[endpoint(header = "If-None-Match")]
    etag: Option<&'a str>,
    #[endpoint(header = "Authorization")]
    auth: Option<&'a str>,
    #[endpoint(header = "X-Session-Token", sensitive)]
    session_token: Option<&'a str>,
    #[endpoint(body)]
    body: CreatePayload<'a>,
}

#[derive(Endpoint)]
#[endpoint(GET "/account", output = ())]
struct GetAccount<'a> {
    #[endpoint(header = "X-Api-Key")]
    api_key: &'a str,
}

#[derive(Endpoint)]
#[endpoint(GET "/{type}", output = ())]
struct GetRawKeyword<'a> {
    r#type: &'a str,
    #[endpoint(query)]
    r#in: core::option::Option<&'a str>,
}

#[derive(Endpoint)]
#[endpoint(GET "/files/my%20item%3Fv1/{id}", output = ())]
struct GetEncodedFile {
    id: u32,
    #[endpoint(query)]
    download: bool,
}

#[derive(Clone)]
struct RedactedToken(String);

impl RedactedToken {
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactedToken([REDACTED])")
    }
}

fn value(n: &u32) -> u32 {
    n + 1
}

#[derive(Endpoint)]
#[endpoint(GET "/sessions/{guest_id}/{scopeId}", output = ())]
struct GetProjectedSession<'a> {
    #[endpoint(path, with = RedactedToken::as_str)]
    guest_id: RedactedToken,
    #[endpoint(path = "scopeId", with = RedactedToken::as_str)]
    scope: &'a RedactedToken,
    #[endpoint(query, with = RedactedToken::as_str)]
    session_id: RedactedToken,
    #[endpoint(query = "alt_session", with = RedactedToken::as_str)]
    alt: Option<RedactedToken>,
    #[endpoint(query = "borrow_session", with = RedactedToken::as_str)]
    borrowed: Option<&'a RedactedToken>,
    #[endpoint(query, with = value)]
    next_page: Option<u32>,
}

struct StubTransport {
    status: StatusCode,
    payload: &'static [u8],
}

impl Transport for StubTransport {
    async fn send(&self, _request: Request) -> Result<Response, Error> {
        Ok(http::Response::builder()
            .status(self.status)
            .body(Body::from(self.payload))
            .unwrap())
    }
}

#[test]
fn handwritten_and_derived_endpoints_share_identical_wire_requests() {
    let hw = HandwrittenMovie {
        id: 550,
        language: Some("zh-CN"),
    };
    let hw_req = hw.request().unwrap();
    assert_eq!(hw_req.method(), Method::GET);
    assert_eq!(hw_req.uri(), "/movie/550?language=zh-CN");
    assert_eq!(hw_req.headers()["accept"], "application/json");

    let ep = CreateCatalogItem {
        kind: "sci/fi",
        movie_id: 550,
        language: Some("en-US"),
        adult: false,
        tags: vec!["4k", "hdr"],
        append: BTreeSet::from(["videos", "credits"]),
        etag: Some("\"v1\""),
        auth: Some("Bearer top-secret"),
        session_token: Some("session-secret"),
        body: CreatePayload {
            title: "Fight Club",
        },
    };

    let req = ep.request().unwrap();
    assert_eq!(req.method(), Method::POST);
    assert_eq!(
        req.uri().to_string(),
        "/catalog/sci%2Ffi/550?language=en-US&include_adult=false&tag=4k&tag=hdr&append_to_response=credits,videos"
    );
    assert_eq!(req.headers()["if-none-match"], "\"v1\"");
    assert!(!req.headers()["if-none-match"].is_sensitive());
    assert_eq!(req.headers()["authorization"], "Bearer top-secret");
    assert!(req.headers()["authorization"].is_sensitive());
    assert_eq!(req.headers()["x-session-token"], "session-secret");
    assert!(req.headers()["x-session-token"].is_sensitive());
    let req_debug = format!("{req:?}");
    assert!(!req_debug.contains("Bearer top-secret"));
    assert!(!req_debug.contains("session-secret"));
    assert_eq!(req.headers()["accept"], "application/json");
    assert_eq!(req.headers()["content-type"], "application/json");
    assert_eq!(
        req.body().as_bytes().unwrap().as_ref(),
        br#"{"title":"Fight Club"}"#
    );

    let account_req = GetAccount {
        api_key: "key-secret",
    }
    .request()
    .unwrap();
    assert!(account_req.headers()["x-api-key"].is_sensitive());
    assert!(!format!("{account_req:?}").contains("key-secret"));

    let raw_kw = GetRawKeyword {
        r#type: "tv/show",
        r#in: Some("us"),
    };
    assert_eq!(raw_kw.request().unwrap().uri(), "/tv%2Fshow?in=us");

    let encoded_path = GetEncodedFile {
        id: 42,
        download: true,
    };
    let file_uri = encoded_path.request().unwrap().uri().clone();
    assert_eq!(file_uri, "/files/my%20item%3Fv1/42?download=true");
}

#[test]
fn omits_empty_optional_and_collection_parameters() {
    let ep = CreateCatalogItem {
        kind: "movie",
        movie_id: 1,
        language: None,
        adult: true,
        tags: Vec::new(),
        append: BTreeSet::new(),
        etag: None,
        auth: None,
        session_token: None,
        body: CreatePayload { title: "Solo" },
    };
    let req = ep.request().unwrap();
    assert_eq!(req.uri(), "/catalog/movie/1?include_adult=true");
    assert!(req.headers().get("if-none-match").is_none());
    assert!(req.headers().get("authorization").is_none());
    assert!(req.headers().get("x-session-token").is_none());
}

#[test]
fn projects_non_display_path_and_query_fields_and_omits_none() {
    let scope = RedactedToken("scope/a".into());
    let borrowed_tok = RedactedToken("ref+3".into());
    let with_opt = GetProjectedSession {
        guest_id: RedactedToken("guest 1".into()),
        scope: &scope,
        session_id: RedactedToken("sec&ret".into()),
        alt: Some(RedactedToken("alt=2".into())),
        borrowed: Some(&borrowed_tok),
        next_page: Some(1),
    };
    let dbg = format!("{:?} {:?}", with_opt.guest_id, with_opt.session_id);
    assert!(!dbg.contains("guest 1"));
    assert!(!dbg.contains("sec&ret"));

    let req_some = with_opt.request().unwrap();
    assert_eq!(
        req_some.uri(),
        "/sessions/guest%201/scope%2Fa?session_id=sec%26ret&alt_session=alt%3D2&borrow_session=ref%2B3&next_page=2"
    );

    let without_opt = GetProjectedSession {
        guest_id: RedactedToken("g2".into()),
        scope: &scope,
        session_id: RedactedToken("main".into()),
        alt: None,
        borrowed: None,
        next_page: None,
    };
    let req_none = without_opt.request().unwrap();
    assert_eq!(req_none.uri(), "/sessions/g2/scope%2Fa?session_id=main");
}

#[tokio::test]
async fn executes_default_std_api_custom_sdk_api_and_enforces_byte_limit() {
    const PRIVATE_BODY: &str = "private upstream response";

    let ok_empty = StubTransport {
        status: StatusCode::NO_CONTENT,
        payload: b"",
    };
    ok_empty.execute(&GetConfig).await.unwrap();

    let unauthorized = StubTransport {
        status: StatusCode::UNAUTHORIZED,
        payload: PRIVATE_BODY.as_bytes(),
    };
    let error = unauthorized.execute(&GetConfig).await.unwrap_err();
    let debug = format!("{error:?}");
    assert!(!debug.contains(PRIVATE_BODY));
    assert!(debug.contains(&format!("body_len: {}", PRIVATE_BODY.len())));
    match error {
        CallError::Endpoint(JsonError::Status { status, body }) => {
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(&body[..], PRIVATE_BODY.as_bytes());
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let ep = CreateCatalogItem {
        kind: "movie",
        movie_id: 550,
        language: None,
        adult: false,
        tags: Vec::new(),
        append: BTreeSet::new(),
        etag: None,
        auth: None,
        session_token: None,
        body: CreatePayload { title: "X" },
    };

    let ok_item = StubTransport {
        status: StatusCode::OK,
        payload: br#"{"id":550,"title":"X"}"#,
    };
    assert_eq!(
        ok_item.execute(&ep).await.unwrap(),
        Item {
            id: 550,
            title: "X".into()
        }
    );

    let custom_404 = StubTransport {
        status: StatusCode::NOT_FOUND,
        payload: br#"{"status_code":34}"#,
    };
    match custom_404.execute(&ep).await.unwrap_err() {
        CallError::Endpoint(SdkError::Status(code, body)) => {
            assert_eq!(code, StatusCode::NOT_FOUND);
            assert_eq!(&body[..], br#"{"status_code":34}"#);
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let oversized = StubTransport {
        status: StatusCode::OK,
        payload: br#"{"id":550,"title":"this payload exceeds 32 bytes"}"#,
    };
    match oversized.execute(&ep).await.unwrap_err() {
        CallError::Http(err) => {
            assert_eq!(err.kind(), ErrorKind::BodyTooLarge);
            assert_eq!(err.downcast_ref::<BodyTooLarge>().unwrap().limit(), 32);
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let mismatched_json = StubTransport {
        status: StatusCode::OK,
        payload: br#"{"id":"bad-id","title":"X"}"#,
    };

    // Default `StdApi` preserves the full `serde_json::Error` diagnostic.
    let std_err = mismatched_json.execute(&GetStdItem).await.unwrap_err();
    match std_err {
        CallError::Endpoint(JsonError::Json(err)) => {
            assert!(err.is_data());
            assert_eq!(err.line(), 1);
            assert!(err.to_string().contains("invalid type"));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // `ResponseExt::json()` preserves the full `serde_json::Error` cause.
    let raw_resp = mismatched_json
        .send(GetStdItem.request().unwrap())
        .await
        .unwrap();
    let ext_err = raw_resp.json::<Item>().await.unwrap_err();
    assert_eq!(ext_err.kind(), ErrorKind::Body);
    let raw_json_err = ext_err.downcast_ref::<json::Error>().unwrap();
    assert!(raw_json_err.is_data());
    assert_eq!(raw_json_err.line(), 1);

    // Custom `json::Api` continues to receive the raw `serde_json::Error`.
    match mismatched_json.execute(&ep).await.unwrap_err() {
        CallError::Endpoint(SdkError::Json(raw)) => assert!(raw.is_data()),
        other => panic!("unexpected error: {other:?}"),
    }

    // Handwritten `Request` + `Body::json` encodes in-memory JSON and preserves serialization errors.
    let encoded_req = Request::post(
        UriBuilder::new("/items/")
            .segment(&42u32)
            .query_opt("lang", Some("zh-CN")),
    )
    .body(Body::json(&CreatePayload { title: "Arrival" }).unwrap())
    .unwrap();
    assert_eq!(encoded_req.uri(), "/items/42?lang=zh-CN");
    assert_eq!(
        encoded_req.body().as_bytes().unwrap().as_ref(),
        br#"{"title":"Arrival"}"#
    );

    struct FailSerialize;
    impl Serialize for FailSerialize {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("custom serialize failure"))
        }
    }

    let ser_err = Body::json(&FailSerialize).unwrap_err();
    assert_eq!(ser_err.kind(), ErrorKind::InvalidRequest);
    let raw_ser_err = ser_err.downcast_ref::<json::Error>().unwrap();
    assert!(raw_ser_err.is_data());
    assert!(raw_ser_err.to_string().contains("custom serialize failure"));
}

#[tokio::test]
async fn endpoints_attach_path_template_extension_through_client_middleware() {
    struct CaptureTemplate(std::sync::Arc<std::sync::Mutex<Option<EndpointTemplate>>>);

    impl Transport for CaptureTemplate {
        async fn send(&self, request: Request) -> Result<Response, Error> {
            *self.0.lock().unwrap() = request.extensions().get::<EndpointTemplate>().copied();
            Ok(http::Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Body::empty())
                .unwrap())
        }
    }

    struct RecordTemplateMiddleware(std::sync::Arc<std::sync::Mutex<Option<EndpointTemplate>>>);

    impl Middleware for RecordTemplateMiddleware {
        async fn handle<T: Transport>(
            &self,
            request: Request,
            next: &T,
        ) -> Result<Response, Error> {
            *self.0.lock().unwrap() = request.extensions().get::<EndpointTemplate>().copied();
            next.send(request).await
        }
    }

    struct HandwrittenTemplated;

    impl EndpointTrait for HandwrittenTemplated {
        type Output = ();
        type Error = JsonError;

        fn path_template(&self) -> Option<EndpointTemplate> {
            Some(EndpointTemplate::new("/custom/{id}"))
        }

        fn request(&self) -> Result<Request, Self::Error> {
            json::request::<StdApi>(Method::GET, UriBuilder::new("/custom/42"), None)
        }

        fn parse(&self, response: Response<Bytes>) -> Result<Self::Output, Self::Error> {
            json::parse_response::<StdApi, ()>(response)
        }
    }

    assert_eq!(
        GetConfig.path_template(),
        Some(EndpointTemplate::new("/configuration"))
    );
    assert_eq!(
        GetEncodedFile {
            id: 1,
            download: false,
        }
        .path_template(),
        Some(EndpointTemplate::new("/files/my%20item%3Fv1/{id}"))
    );
    assert_eq!(
        HandwrittenMovie {
            id: 1,
            language: None,
        }
        .path_template(),
        None
    );
    assert_eq!(
        HandwrittenTemplated.path_template(),
        Some(EndpointTemplate::new("/custom/{id}"))
    );

    let seen_by_transport = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen_by_middleware = std::sync::Arc::new(std::sync::Mutex::new(None));
    let client = Client::new(CaptureTemplate(std::sync::Arc::clone(&seen_by_transport))).with(
        RecordTemplateMiddleware(std::sync::Arc::clone(&seen_by_middleware)),
    );

    client.execute(&GetConfig).await.unwrap();
    let derived_tpl = seen_by_middleware.lock().unwrap().unwrap();
    assert_eq!(derived_tpl.as_str(), "/configuration");
    assert_eq!(derived_tpl.to_string(), "/configuration");
    assert_eq!(*seen_by_transport.lock().unwrap(), Some(derived_tpl));

    client.execute(&HandwrittenTemplated).await.unwrap();
    let custom_tpl = seen_by_middleware.lock().unwrap().unwrap();
    assert_eq!(custom_tpl.as_str(), "/custom/{id}");
    assert_eq!(*seen_by_transport.lock().unwrap(), Some(custom_tpl));

    client.send(GetConfig.request().unwrap()).await.unwrap();
    assert_eq!(*seen_by_middleware.lock().unwrap(), None);
    assert_eq!(*seen_by_transport.lock().unwrap(), None);
}
