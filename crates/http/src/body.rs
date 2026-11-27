use core::any::Any;
use core::fmt;
use core::future::poll_fn;
use core::mem;
use core::pin::{Pin, pin};
use core::task::{Context, Poll, ready};
use std::borrow::Cow;

use bytes::Bytes;
use futures_core::Stream;
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyExt;
use pin_project_lite::pin_project;
use sync_wrapper::SyncWrapper;

use crate::endpoint::DEFAULT_MAX_RESPONSE_BYTES;
use crate::error::{BoxError, Error, ErrorKind};

type ErasedBody = http_body_util::combinators::BoxBody<Bytes, Error>;

pub(crate) fn try_downcast<T: 'static, K: 'static>(value: K) -> Result<T, K> {
    let mut slot = Some(value);
    if let Some(target) = (&mut slot as &mut dyn Any).downcast_mut::<Option<T>>() {
        if let Some(taken) = target.take() {
            return Ok(taken);
        }
    }
    #[allow(
        clippy::unwrap_used,
        reason = "slot was initialized to Some and only taken when returning early above"
    )]
    Err(slot.unwrap())
}

/// Request or response HTTP body with a zero-allocation fast path for in-memory [`Bytes`] and
/// type-erased streaming for arbitrary [`http_body::Body`] or [`Stream`] sources.
#[must_use]
pub struct Body {
    kind: Kind,
}

enum Kind {
    Once(Bytes),
    Stream {
        body: ErasedBody,
        omit_upper_bound: bool,
    },
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Once(bytes) => f.debug_tuple("Body::Once").field(&bytes.len()).finish(),
            Kind::Stream { .. } => f.write_str("Body::Stream"),
        }
    }
}

impl Body {
    /// Creates an empty body without heap allocation.
    pub const fn empty() -> Self {
        Self {
            kind: Kind::Once(Bytes::new()),
        }
    }

    /// Wraps an arbitrary [`http_body::Body`], avoiding double-boxing when `body` is already [`Body`]
    /// or [`http_body_util::Empty`], and preserving [`http_body::Body::size_hint`] and end-of-stream
    /// state across `!Sync` body streams.
    pub fn new<B>(body: B) -> Self
    where
        B: HttpBody<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        let body = match try_downcast::<Self, B>(body) {
            Ok(existing) => return existing,
            Err(body) => body,
        };
        let body = match try_downcast::<http_body_util::Empty<Bytes>, B>(body) {
            Ok(_) => return Self::empty(),
            Err(body) => body,
        };
        let size_hint = body.size_hint();
        let end_stream = body.is_end_stream();
        let synced = SyncBody {
            inner: SyncWrapper::new(body),
            size_hint,
            end_stream,
        };
        Self {
            kind: Kind::Stream {
                body: synced.map_err(Error::from_body_error).boxed(),
                omit_upper_bound: false,
            },
        }
    }

    /// Creates a streaming [`Body`] from any [`Stream`] of byte chunks.
    pub fn from_stream<S, D, E>(stream: S) -> Self
    where
        S: Stream<Item = Result<D, E>> + Send + 'static,
        D: Into<Bytes>,
        E: Into<BoxError>,
    {
        let body = StreamBody {
            stream: SyncWrapper::new(stream),
        };
        Self {
            kind: Kind::Stream {
                body: body.boxed(),
                omit_upper_bound: false,
            },
        }
    }

    /// Serializes `value` into an in-memory JSON [`Body`].
    ///
    /// Pair with [`http::Request::builder`] (setting `content-type: application/json`) when
    /// building requests imperatively without [`Endpoint`](crate::Endpoint).
    ///
    /// # Errors
    ///
    /// Fails with [`ErrorKind::InvalidRequest`] (wrapping [`json::CodecError`](crate::json::CodecError))
    /// if JSON serialization fails.
    #[cfg(feature = "json")]
    pub fn json<T: serde::Serialize + ?Sized>(value: &T) -> Result<Self, Error> {
        serde_json::to_vec(value).map(Self::from).map_err(|err| {
            Error::wrap(
                ErrorKind::InvalidRequest,
                "failed to serialize JSON request body",
                crate::json::CodecError::from(err),
            )
        })
    }

    /// Returns a view of the buffered bytes if this body is already in memory, or `None` if it is
    /// a live stream.
    #[must_use]
    pub fn as_bytes(&self) -> Option<&Bytes> {
        match &self.kind {
            Kind::Once(bytes) => Some(bytes),
            Kind::Stream { .. } => None,
        }
    }

    /// Clones an in-memory body in `O(1)` time, returning `None` if the body is a non-replayable
    /// stream.
    #[must_use]
    pub fn try_clone(&self) -> Option<Self> {
        match &self.kind {
            Kind::Once(bytes) => Some(Self {
                kind: Kind::Once(bytes.clone()),
            }),
            Kind::Stream { .. } => None,
        }
    }

    #[cfg(feature = "reqwest")]
    pub(crate) fn into_once(self) -> Result<Bytes, Self> {
        match self.kind {
            Kind::Once(bytes) => Ok(bytes),
            kind @ Kind::Stream { .. } => Err(Self { kind }),
        }
    }

    /// Converts this body into a [`Stream`] of non-empty data frames, discarding trailers.
    pub fn into_data_stream(self) -> BodyDataStream {
        BodyDataStream { inner: self }
    }

    /// Collects the body into [`Bytes`], aborting immediately with [`ErrorKind::BodyTooLarge`] if
    /// total data exceeds `max_bytes`.
    ///
    /// # Errors
    ///
    /// Fails if reading a frame fails or the accumulated byte count exceeds `max_bytes`.
    pub async fn collect_limited(self, max_bytes: usize) -> Result<Bytes, Error> {
        match self.kind {
            Kind::Once(bytes) => {
                if bytes.len() > max_bytes {
                    return Err(Error::body_too_large(max_bytes));
                }
                Ok(bytes)
            }
            Kind::Stream { body, .. } => collect_stream_limited(body, max_bytes).await,
        }
    }

    /// Collects the body into [`Bytes`] up to [`DEFAULT_MAX_RESPONSE_BYTES`].
    ///
    /// # Errors
    ///
    /// Fails if reading a frame fails or the body exceeds [`DEFAULT_MAX_RESPONSE_BYTES`].
    pub async fn bytes(self) -> Result<Bytes, Error> {
        self.collect_limited(DEFAULT_MAX_RESPONSE_BYTES).await
    }

    /// Collects the body as validated UTF-8 text up to [`DEFAULT_MAX_RESPONSE_BYTES`].
    ///
    /// # Errors
    ///
    /// Fails if reading fails, the body exceeds [`DEFAULT_MAX_RESPONSE_BYTES`], or the payload is
    /// not valid UTF-8. Invalid UTF-8 returns [`ErrorKind::Body`] with a [`core::str::Utf8Error`]
    /// cause containing only the error position and, when known, the length of the invalid
    /// sequence.
    pub async fn text(self) -> Result<String, Error> {
        let bytes = self.bytes().await?;
        String::from_utf8(Vec::from(bytes)).map_err(|err| {
            let utf8_err = err.utf8_error();
            Error::wrap(ErrorKind::Body, "body is not valid UTF-8", utf8_err)
        })
    }
}

async fn collect_stream_limited(stream: ErasedBody, max_bytes: usize) -> Result<Bytes, Error> {
    enum Acc {
        Empty,
        Single(Bytes),
        Buffered(Vec<u8>),
    }

    let mut stream = pin!(stream);
    let mut acc = Acc::Empty;
    let mut total = 0usize;

    while let Some(frame) = poll_fn(|cx| stream.as_mut().poll_frame(cx)).await {
        if let Ok(data) = frame?.into_data() {
            if !data.is_empty() {
                total = total
                    .checked_add(data.len())
                    .filter(|&sum| sum <= max_bytes)
                    .ok_or_else(|| Error::body_too_large(max_bytes))?;
                acc = match acc {
                    Acc::Empty => Acc::Single(data),
                    Acc::Single(first) => {
                        let cap = total.max(64).min(max_bytes);
                        let mut buf = Vec::with_capacity(cap);
                        buf.extend_from_slice(&first);
                        buf.extend_from_slice(&data);
                        Acc::Buffered(buf)
                    }
                    Acc::Buffered(mut buf) => {
                        if total > buf.capacity() {
                            let doubled = buf.capacity().saturating_mul(2);
                            let target = doubled.max(total).min(max_bytes);
                            buf.reserve_exact(target - buf.len());
                        }
                        buf.extend_from_slice(&data);
                        Acc::Buffered(buf)
                    }
                };
            }
        }
    }

    Ok(match acc {
        Acc::Empty => Bytes::new(),
        Acc::Single(single) => single,
        Acc::Buffered(buf) => Bytes::from(buf),
    })
}

impl Default for Body {
    fn default() -> Self {
        Self::empty()
    }
}

impl From<()> for Body {
    fn from((): ()) -> Self {
        Self::empty()
    }
}

impl From<Bytes> for Body {
    fn from(bytes: Bytes) -> Self {
        Self {
            kind: Kind::Once(bytes),
        }
    }
}

impl From<Vec<u8>> for Body {
    fn from(bytes: Vec<u8>) -> Self {
        Self::from(Bytes::from(bytes))
    }
}

impl From<&'static [u8]> for Body {
    fn from(bytes: &'static [u8]) -> Self {
        Self::from(Bytes::from_static(bytes))
    }
}

impl From<Cow<'static, [u8]>> for Body {
    fn from(bytes: Cow<'static, [u8]>) -> Self {
        match bytes {
            Cow::Borrowed(slice) => Self::from(slice),
            Cow::Owned(vec) => Self::from(vec),
        }
    }
}

impl From<String> for Body {
    fn from(text: String) -> Self {
        Self::from(Bytes::from(text))
    }
}

impl From<&'static str> for Body {
    fn from(text: &'static str) -> Self {
        Self::from(Bytes::from_static(text.as_bytes()))
    }
}

impl From<Cow<'static, str>> for Body {
    fn from(text: Cow<'static, str>) -> Self {
        match text {
            Cow::Borrowed(slice) => Self::from(slice),
            Cow::Owned(string) => Self::from(string),
        }
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        match &mut self.get_mut().kind {
            Kind::Once(bytes) => {
                if bytes.is_empty() {
                    Poll::Ready(None)
                } else {
                    Poll::Ready(Some(Ok(Frame::data(mem::take(bytes)))))
                }
            }
            Kind::Stream { body, .. } => Pin::new(body).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.kind {
            Kind::Once(bytes) => bytes.is_empty(),
            Kind::Stream { body, .. } => body.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.kind {
            Kind::Once(bytes) => SizeHint::with_exact(bytes.len() as u64),
            Kind::Stream {
                body,
                omit_upper_bound,
            } => {
                let hint = body.size_hint();
                if *omit_upper_bound && !body.is_end_stream() {
                    let mut lower_only = SizeHint::default();
                    lower_only.set_lower(hint.lower());
                    lower_only
                } else {
                    hint
                }
            }
        }
    }
}

/// Suppresses the upper bound of [`http_body::Body::size_hint`] on HTTP/1.1 requests that declare
/// `Trailer` without an explicit `Content-Length`, keeping automatic HTTP/1.1 framing on `chunked`
/// so trailing headers are not dropped.
#[cfg(any(test, feature = "hyper", feature = "reqwest"))]
pub(crate) fn prepare_h1_trailers(request: &mut crate::Request) {
    let uses_auto_h1_trailers = request.version() == http::Version::HTTP_11
        && request.headers().contains_key(http::header::TRAILER)
        && !request.headers().contains_key(http::header::CONTENT_LENGTH);
    if !uses_auto_h1_trailers {
        return;
    }
    if let Kind::Stream {
        omit_upper_bound, ..
    } = &mut request.body_mut().kind
    {
        *omit_upper_bound = true;
    }
}

/// [`Stream`] of non-empty data chunks produced by [`Body::into_data_stream`].
#[must_use]
#[derive(Debug)]
pub struct BodyDataStream {
    inner: Body,
}

impl Stream for BodyDataStream {
    type Item = Result<Bytes, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match ready!(Pin::new(&mut self.inner).poll_frame(cx)) {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        if !data.is_empty() {
                            return Poll::Ready(Some(Ok(data)));
                        }
                    }
                }
                Some(Err(error)) => return Poll::Ready(Some(Err(error))),
                None => return Poll::Ready(None),
            }
        }
    }
}

pin_project! {
    struct SyncBody<B> {
        #[pin]
        inner: SyncWrapper<B>,
        size_hint: SizeHint,
        end_stream: bool,
    }
}

impl<B: HttpBody> HttpBody for SyncBody<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.project();
        let mut inner = this.inner.get_pin_mut();
        let poll = inner.as_mut().poll_frame(cx);
        if matches!(poll, Poll::Ready(None)) {
            *this.size_hint = SizeHint::with_exact(0);
            *this.end_stream = true;
        } else {
            *this.size_hint = inner.size_hint();
            *this.end_stream = inner.is_end_stream();
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.end_stream
    }

    #[allow(
        clippy::clone_on_copy,
        reason = "http-body 1.0.x SizeHint implements Clone without Copy"
    )]
    fn size_hint(&self) -> SizeHint {
        self.size_hint.clone()
    }
}

pin_project! {
    struct StreamBody<S> {
        #[pin]
        stream: SyncWrapper<S>,
    }
}

impl<S, D, E> HttpBody for StreamBody<S>
where
    S: Stream<Item = Result<D, E>>,
    D: Into<Bytes>,
    E: Into<BoxError>,
{
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        match ready!(self.project().stream.get_pin_mut().poll_next(cx)) {
            Some(Ok(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk.into())))),
            Some(Err(error)) => Poll::Ready(Some(Err(Error::from_body_error(error)))),
            None => Poll::Ready(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use core::convert::Infallible;

    use super::*;

    fn assert_send_sync_unpin<T: Send + Sync + Unpin>() {}

    #[test]
    fn body_satisfies_send_sync_unpin() {
        assert_send_sync_unpin::<Body>();
    }

    #[test]
    fn in_memory_body_is_inspectable_and_clonable() {
        let body = Body::from("hello");
        assert_eq!(body.as_bytes(), Some(&Bytes::from_static(b"hello")));
        let cloned = body.try_clone().unwrap();
        assert_eq!(cloned.as_bytes(), Some(&Bytes::from_static(b"hello")));
    }

    #[tokio::test]
    async fn preserves_size_hint_end_stream_and_lifetime_for_custom_http_body() {
        use core::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        struct DropTrackedEmpty(Arc<AtomicBool>);
        impl Drop for DropTrackedEmpty {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        impl HttpBody for DropTrackedEmpty {
            type Data = Bytes;
            type Error = Infallible;

            fn poll_frame(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
                Poll::Ready(None)
            }

            fn is_end_stream(&self) -> bool {
                true
            }

            fn size_hint(&self) -> SizeHint {
                SizeHint::with_exact(0)
            }
        }

        let std_empty = Body::new(http_body_util::Empty::<Bytes>::new());
        assert_eq!(std_empty.as_bytes(), Some(&Bytes::new()));
        assert!(std_empty.try_clone().is_some());

        let dropped = Arc::new(AtomicBool::new(false));
        let custom_empty = Body::new(DropTrackedEmpty(Arc::clone(&dropped)));
        assert!(!dropped.load(Ordering::SeqCst));
        assert!(custom_empty.as_bytes().is_none());
        assert!(custom_empty.try_clone().is_none());
        assert!(custom_empty.is_end_stream());
        assert_eq!(custom_empty.size_hint().exact(), Some(0));
        drop(custom_empty);
        assert!(dropped.load(Ordering::SeqCst));

        struct NonSyncSizedBody {
            chunk: core::cell::Cell<Option<&'static [u8]>>,
            _pinned: core::marker::PhantomPinned,
        }

        impl HttpBody for NonSyncSizedBody {
            type Data = Bytes;
            type Error = Infallible;

            fn poll_frame(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
                let chunk = self.as_ref().get_ref().chunk.take();
                Poll::Ready(chunk.map(|b| Ok(Frame::data(Bytes::from_static(b)))))
            }

            fn is_end_stream(&self) -> bool {
                self.chunk.get().is_none()
            }

            fn size_hint(&self) -> SizeHint {
                let len = self.chunk.get().map_or(0, <[u8]>::len);
                SizeHint::with_exact(len as u64)
            }
        }

        let mut req = http::Request::post("/upload")
            .header(http::header::TRAILER, "x-checksum")
            .body(Body::new(NonSyncSizedBody {
                chunk: core::cell::Cell::new(Some(b"hello sized")),
                _pinned: core::marker::PhantomPinned,
            }))
            .unwrap();
        assert_eq!(req.body().size_hint().exact(), Some(11));
        prepare_h1_trailers(&mut req);
        assert_eq!(req.body().size_hint().lower(), 11);
        assert_eq!(req.body().size_hint().upper(), None);

        let mut sized = Body::new(NonSyncSizedBody {
            chunk: core::cell::Cell::new(Some(b"hello sized")),
            _pinned: core::marker::PhantomPinned,
        });
        assert!(sized.as_bytes().is_none());
        assert!(!sized.is_end_stream());
        assert_eq!(sized.size_hint().exact(), Some(11));

        let frame = poll_fn(|cx| Pin::new(&mut sized).poll_frame(cx)).await;
        let data = frame.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, Bytes::from_static(b"hello sized"));
        assert!(sized.is_end_stream());
        assert_eq!(sized.size_hint().exact(), Some(0));
    }

    #[tokio::test]
    async fn accepts_boxed_errors_and_classifies_io_timeouts_by_type_only() {
        struct OnceErr<F>(Option<F>);
        impl<F: FnOnce() -> BoxError + Unpin> Stream for OnceErr<F> {
            type Item = Result<&'static [u8], BoxError>;

            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                Poll::Ready(self.0.take().map(|f| Err(f())))
            }
        }

        for make_err in [
            || -> BoxError { Box::new(std::io::Error::from(std::io::ErrorKind::TimedOut)) },
            || -> BoxError {
                Box::new(std::io::Error::other(std::io::Error::from(
                    std::io::ErrorKind::TimedOut,
                )))
            },
        ] {
            let err = Body::from_stream(OnceErr(Some(make_err)))
                .bytes()
                .await
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Timeout);
            assert_eq!(err.to_string(), "body stream timed out");
        }

        #[derive(Debug)]
        struct Elapsed(());
        impl fmt::Display for Elapsed {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("request timed out")
            }
        }
        impl core::error::Error for Elapsed {}

        let lookalike = Body::from_stream(OnceErr(Some(|| -> BoxError { Box::new(Elapsed(())) })))
            .bytes()
            .await
            .unwrap_err();
        assert_eq!(lookalike.kind(), ErrorKind::Body);
        assert_eq!(lookalike.to_string(), "body stream failed");
        assert!(lookalike.downcast_ref::<Elapsed>().is_some());
    }

    #[tokio::test]
    async fn enforces_byte_limit_on_once_and_stream_bodies() {
        let err = Body::from("abcdef").collect_limited(3).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::BodyTooLarge);
        assert_eq!(
            err.downcast_ref::<crate::BodyTooLarge>().unwrap().limit(),
            3
        );

        struct TwoChunks(u8);
        impl Stream for TwoChunks {
            type Item = Result<&'static [u8], Infallible>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                self.0 += 1;
                match self.0 {
                    1 => Poll::Ready(Some(Ok(b"1234"))),
                    2 => Poll::Ready(Some(Ok(b"5678"))),
                    _ => Poll::Ready(None),
                }
            }
        }

        let err = Body::from_stream(TwoChunks(0))
            .collect_limited(5)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::BodyTooLarge);
    }

    #[tokio::test]
    async fn collects_single_and_multi_chunk_text_and_redacts_invalid_utf8() {
        use core::str::Utf8Error;
        use std::string::FromUtf8Error;

        struct SliceStream(&'static [&'static [u8]], usize);
        impl Stream for SliceStream {
            type Item = Result<&'static [u8], Infallible>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                let Some(&chunk) = self.0.get(self.1) else {
                    return Poll::Ready(None);
                };
                self.1 += 1;
                Poll::Ready(Some(Ok(chunk)))
            }
        }

        let empty = Body::from_stream(SliceStream(&[b""], 0));
        assert_eq!(empty.text().await.unwrap(), "");

        let single = Body::from_stream(SliceStream(&[b"hello"], 0));
        assert_eq!(single.text().await.unwrap(), "hello");

        let multi = Body::from_stream(SliceStream(&[b"", b"hello ", b"", b"world", b"!"], 0));
        assert_eq!(multi.text().await.unwrap(), "hello world!");

        let payload = b"secret-token\xff\xfe";
        let invalid = Body::from(&payload[..]).text().await.unwrap_err();
        assert_eq!(invalid.kind(), ErrorKind::Body);
        assert_eq!(invalid.to_string(), "body is not valid UTF-8");
        assert!(invalid.downcast_ref::<FromUtf8Error>().is_none());
        let utf8 = invalid.downcast_ref::<Utf8Error>().unwrap();
        assert_eq!(utf8.valid_up_to(), b"secret-token".len());
        assert_eq!(utf8.error_len(), Some(1));
        let debug = format!("{invalid:?}");
        assert!(!debug.contains("secret-token"));
        assert!(!debug.contains("115, 101, 99"));
    }

    #[tokio::test]
    async fn merges_small_frames_incrementally_within_byte_limit() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        struct ByteByByte {
            remaining: usize,
            polls: Arc<AtomicUsize>,
        }

        impl Stream for ByteByByte {
            type Item = Result<Bytes, Infallible>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                if self.remaining == 0 {
                    return Poll::Ready(None);
                }
                self.remaining -= 1;
                self.polls.fetch_add(1, Ordering::Relaxed);
                Poll::Ready(Some(Ok(Bytes::from(vec![b'x']))))
            }
        }

        let polls = Arc::new(AtomicUsize::new(0));
        let ok_stream = ByteByByte {
            remaining: 4096,
            polls: Arc::clone(&polls),
        };
        let collected = Body::from_stream(ok_stream)
            .collect_limited(4096)
            .await
            .unwrap();
        assert_eq!(collected.len(), 4096);
        assert!(collected.iter().all(|&b| b == b'x'));
        assert_eq!(polls.load(Ordering::Relaxed), 4096);

        let abort_polls = Arc::new(AtomicUsize::new(0));
        let over_stream = ByteByByte {
            remaining: 200,
            polls: Arc::clone(&abort_polls),
        };
        let err = Body::from_stream(over_stream)
            .collect_limited(100)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::BodyTooLarge);
        assert_eq!(abort_polls.load(Ordering::Relaxed), 101);
    }
}
