//! Public, SemVer-stable URI path, query, and header encoding primitives shared by manual
//! [`Endpoint`](crate::Endpoint) implementations, `#[derive(Endpoint)]`, and code generators.

use core::fmt::{self, Display, Write};

use http::Uri;
use http::header::HeaderValue;

/// Value-chaining builder for URI paths and queries with RFC 3986 percent-encoding.
///
/// HTTP endpoints use origin-form targets (`/path?query`). The builder also accepts the HTTP
/// asterisk-form target (`*`). `Debug` formatting on `UriBuilder` omits query parameters so
/// credentials passed in query strings are not written to logs; once built into an [`http::Uri`]
/// or placed on a [`Request`](crate::Request), `http::Uri`'s own `Debug` output includes the full
/// path and query.
///
/// Hand-written endpoints, `#[derive(Endpoint)]`, and future code generators target `UriBuilder`
/// directly so no private runtime glue is needed.
#[derive(Default, Clone)]
#[must_use]
pub struct UriBuilder {
    text: String,
    has_query: bool,
}

impl fmt::Debug for UriBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (path, has_query) = match self.text.split_once('?') {
            Some((path, _)) => (path, true),
            None => (self.text.as_str(), self.has_query),
        };
        f.debug_struct("UriBuilder")
            .field("path", &path)
            .field("has_query", &has_query)
            .finish()
    }
}

impl UriBuilder {
    /// Starts an origin-form URI with a pre-validated literal path prefix such as `"/movie/"`.
    pub fn new(literal_prefix: &str) -> Self {
        Self {
            text: literal_prefix.to_owned(),
            has_query: literal_prefix.contains('?'),
        }
    }

    /// Appends a literal URI path fragment without encoding (for example `"/credits"`).
    pub fn literal(mut self, part: &str) -> Self {
        self.has_query |= part.contains('?');
        self.text.push_str(part);
        self
    }

    /// Appends `value` as one RFC 3986 percent-encoded path segment.
    pub fn segment<T: Display + ?Sized>(mut self, value: &T) -> Self {
        encode_unreserved(&mut self.text, value);
        self
    }

    /// Appends a `key=value` query pair, percent-encoding both `key` and `value`.
    pub fn query<T: Display + ?Sized>(mut self, key: &str, value: &T) -> Self {
        self.push_query_sep();
        encode_unreserved_str(&mut self.text, key);
        self.text.push('=');
        encode_unreserved(&mut self.text, value);
        self
    }

    /// Appends `key=value` when `value` is `Some`, omitting the parameter when `None`.
    ///
    /// `T` is the element type inside `Option<T>` (including borrowed forms such as `&str` or
    /// `&String`); prefer type inference (`query_opt("k", opt.as_ref())`) or write `&T` explicitly
    /// (`query_opt::<&String>("k", opt.as_ref())`) when turbofish annotations are needed.
    pub fn query_opt<T: Display>(self, key: &str, value: Option<T>) -> Self {
        match value {
            Some(val) => self.query(key, &val),
            None => self,
        }
    }

    /// Appends one `key=item` query pair per element in `values` (OpenAPI `explode: true`),
    /// omitting the parameter when `values` is empty.
    pub fn query_many<I>(mut self, key: &str, values: I) -> Self
    where
        I: IntoIterator,
        I::Item: Display,
    {
        for item in values {
            self = self.query(key, &item);
        }
        self
    }

    /// Appends one `key=item` query pair per element when `values` is `Some` and non-empty.
    pub fn query_many_opt<I>(self, key: &str, values: Option<I>) -> Self
    where
        I: IntoIterator,
        I::Item: Display,
    {
        match values {
            Some(iter) => self.query_many(key, iter),
            None => self,
        }
    }

    /// Appends a single comma-joined `key=a,b,c` query parameter (OpenAPI `explode: false` and
    /// `append_to_response`), omitting the parameter when `values` is empty.
    pub fn query_csv<I>(mut self, key: &str, values: I) -> Self
    where
        I: IntoIterator,
        I::Item: Display,
    {
        let mut iter = values.into_iter();
        let Some(first) = iter.next() else {
            return self;
        };
        self.push_query_sep();
        encode_unreserved_str(&mut self.text, key);
        self.text.push('=');
        encode_unreserved(&mut self.text, &first);
        for item in iter {
            self.text.push(',');
            encode_unreserved(&mut self.text, &item);
        }
        self
    }

    /// Appends a comma-joined `key=a,b,c` query parameter when `values` is `Some` and non-empty.
    pub fn query_csv_opt<I>(self, key: &str, values: Option<I>) -> Self
    where
        I: IntoIterator,
        I::Item: Display,
    {
        match values {
            Some(iter) => self.query_csv(key, iter),
            None => self,
        }
    }

    /// Returns the raw request-target text built so far.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Parses the assembled path and query into an [`http::Uri`], using `/` for empty input.
    ///
    /// # Errors
    ///
    /// Fails if the assembled text cannot be parsed as an [`http::uri::PathAndQuery`].
    pub fn build(self) -> Result<Uri, http::Error> {
        if self.text.is_empty() {
            return Ok(Uri::from_static("/"));
        }
        Uri::builder().path_and_query(self.text).build()
    }

    fn push_query_sep(&mut self) {
        self.text.push(if self.has_query { '&' } else { '?' });
        self.has_query = true;
    }
}

impl TryFrom<UriBuilder> for Uri {
    type Error = http::Error;

    fn try_from(builder: UriBuilder) -> Result<Self, Self::Error> {
        builder.build()
    }
}

/// Converts a [`Display`] value into an HTTP [`HeaderValue`].
///
/// # Errors
///
/// Fails when the formatted string contains bytes disallowed in HTTP header values.
pub fn header_value<T: Display + ?Sized>(value: &T) -> Result<HeaderValue, http::Error> {
    let mut buf = String::new();
    let _ = write!(buf, "{value}");
    HeaderValue::try_from(buf).map_err(http::Error::from)
}

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

struct PercentWriter<'a>(&'a mut String);

impl fmt::Write for PercentWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        encode_unreserved_str(self.0, s);
        Ok(())
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn encode_unreserved_str(out: &mut String, raw: &str) {
    let bytes = raw.as_bytes();
    let mut start = 0;
    for (idx, &byte) in bytes.iter().enumerate() {
        if !is_unreserved(byte) {
            if start < idx {
                out.push_str(&raw[start..idx]);
            }
            out.push('%');
            out.push(char::from(HEX_UPPER[usize::from(byte >> 4)]));
            out.push(char::from(HEX_UPPER[usize::from(byte & 0x0F)]));
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        out.push_str(&raw[start..]);
    }
}

/// Writes `value` into `out` with every byte outside RFC 3986 unreserved characters
/// (`ALPHA / DIGIT / "-" / "." / "_" / "~"`) percent-encoded in uppercase hex.
fn encode_unreserved<T: Display + ?Sized>(out: &mut String, value: &T) {
    let _ = write!(PercentWriter(out), "{value}");
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn builds_path_and_query_without_accepting_authority_or_scheme() {
        assert!(UriBuilder::new("example.org:443").build().is_err());
        assert!(UriBuilder::new("https://example.org/x").build().is_err());
        assert_eq!(
            UriBuilder::default().build().unwrap(),
            Uri::from_static("/")
        );
        assert_eq!(
            UriBuilder::default().query("x", &1).build().unwrap(),
            Uri::from_static("/?x=1")
        );
        assert_eq!(UriBuilder::new("*").build().unwrap(), Uri::from_static("*"));
    }

    #[test]
    fn chains_segments_queries_many_and_csv() {
        let append = BTreeSet::from(["videos", "credits", "a/b"]);
        let uri = UriBuilder::new("/movie/")
            .segment("550/foo")
            .query("q", "café & co")
            .query_opt("region", None::<&str>)
            .query_opt("lang", Some("zh-CN"))
            .query_opt("page", Some(2u32))
            .query_many("tag", ["x", "y"])
            .query_csv("append_to_response", &append)
            .query_csv("empty", Vec::<&str>::new())
            .build()
            .unwrap();

        assert_eq!(
            uri.to_string(),
            "/movie/550%2Ffoo?q=caf%C3%A9%20%26%20co&lang=zh-CN&page=2&tag=x&tag=y&append_to_response=a%2Fb,credits,videos"
        );

        let req = http::Request::get(
            UriBuilder::new("/movie/")
                .segment(&550)
                .query_opt("lang", Some("en-US")),
        )
        .body(())
        .unwrap();
        assert_eq!(req.uri(), "/movie/550?lang=en-US");

        assert!(
            http::Request::get(UriBuilder::new("https://example.org/x"))
                .body(())
                .is_err()
        );
    }

    #[test]
    fn debug_redacts_query_parameters() {
        let plain = UriBuilder::new("/movie/").segment(&550);
        assert_eq!(
            format!("{plain:?}"),
            r#"UriBuilder { path: "/movie/550", has_query: false }"#
        );

        let with_secret = UriBuilder::new("/movie/")
            .segment(&550)
            .query("api_key", &"secret-token");
        let debug = format!("{with_secret:?}");
        assert!(!debug.contains("secret-token"));
        assert!(!debug.contains("api_key"));
        assert_eq!(
            debug,
            r#"UriBuilder { path: "/movie/550", has_query: true }"#
        );
    }

    #[test]
    fn streams_multipart_display_and_validates_header_values() {
        struct Composite<'a>(&'a str, &'a str);
        impl fmt::Display for Composite<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}/{}?x=1", self.0, self.1)
            }
        }

        let uri = UriBuilder::new("/items/")
            .segment(&Composite("sci", "café"))
            .query("k 1", &Composite("a", "b~"))
            .build()
            .unwrap();
        assert_eq!(uri, "/items/sci%2Fcaf%C3%A9%3Fx%3D1?k%201=a%2Fb~%3Fx%3D1");

        let hv = header_value(&Composite("v1", "ok")).unwrap();
        assert_eq!(hv, "v1/ok?x=1");
        assert!(header_value("bad\nheader").is_err());
    }
}
