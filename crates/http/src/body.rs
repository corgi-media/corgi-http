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

pub(crate) enum Kind {
    Once(Bytes),
    Stream(ErasedBody),
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Once(bytes) => f.debug_tuple("Body::Once").field(&bytes.len()).finish(),
            Kind::Stream(_) => f.write_str("Body::Stream"),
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
    /// or [`http_body_util::Empty`], and safely supporting `!Sync` body streams.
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
        let synced = SyncBody {
            inner: SyncWrapper::new(body),
        };
        Self {
            kind: Kind::Stream(synced.map_err(Error::from_body_error).boxed()),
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
            kind: Kind::Stream(body.boxed()),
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
            Kind::Stream(_) => None,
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
            Kind::Stream(_) => None,
        }
    }

    #[cfg(feature = "reqwest")]
    pub(crate) fn into_kind(self) -> Kind {
        self.kind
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
            Kind::Stream(stream) => collect_stream_limited(stream, max_bytes).await,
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
    /// not valid UTF-8.
    pub async fn text(self) -> Result<String, Error> {
        let bytes = self.bytes().await?;
        String::from_utf8(bytes.to_vec())
            .map_err(|err| Error::wrap(ErrorKind::Body, "body is not valid UTF-8", err))
    }
}

async fn collect_stream_limited(stream: ErasedBody, max_bytes: usize) -> Result<Bytes, Error> {
    let mut stream = pin!(stream);
    let mut chunks: Vec<Bytes> = Vec::new();
    let mut total = 0usize;

    while let Some(frame) = poll_fn(|cx| stream.as_mut().poll_frame(cx)).await {
        if let Ok(data) = frame?.into_data() {
            if !data.is_empty() {
                total = total
                    .checked_add(data.len())
                    .filter(|&sum| sum <= max_bytes)
                    .ok_or_else(|| Error::body_too_large(max_bytes))?;
                chunks.push(data);
            }
        }
    }

    Ok(match chunks.as_slice() {
        [] => Bytes::new(),
        [single] => single.clone(),
        many => Bytes::from(many.concat()),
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
            Kind::Stream(stream) => Pin::new(stream).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.kind {
            Kind::Once(bytes) => bytes.is_empty(),
            Kind::Stream(stream) => stream.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.kind {
            Kind::Once(bytes) => SizeHint::with_exact(bytes.len() as u64),
            Kind::Stream(stream) => stream.size_hint(),
        }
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
    }
}

impl<B: HttpBody> HttpBody for SyncBody<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        self.project().inner.get_pin_mut().poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        false
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::default()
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
}
