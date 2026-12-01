# Public contract decisions

## Transport and middleware

- Implement `Transport` directly on supported HTTP clients in the contract crate. Splitting those implementations into separate crates would require wrapper types under Rust's orphan rules.
- Cloned `Client` handles share a transport and its connection pool. The last middleware added runs first, so add authentication before `BaseUrl` when authentication checks the resolved destination.
- Endpoints build origin-form URIs. `BaseUrl` rejects requests that already have an authority. Redirects inside a transport bypass middleware. See the [crate documentation](../crates/http/src/lib.rs) for credential-safe client and logging configuration.
- Preserve Tower readiness on the service instance that receives the call. Keep TLS and proxy configuration with the application.

## Bodies and failures

- One concrete body type supports bytes and streams, including streams that are neither `Sync` nor `Unpin`. Preserve size hints and trailers. For HTTP/1.1 streaming uploads with trailers and no explicit content length, allow chunked framing.
- `send` streams the response. `execute` enforces the endpoint's byte limit while reading frames, including error responses. A content-length check alone misses oversized streams.
- `CallError::Endpoint` carries construction and parsing errors. Transport, middleware, and collection failures use `CallError::Http`. Classify timeouts by type or error code. Preserve Tower's timeout cause as a transport failure to keep the Tower feature runtime-free.
- Keep JSON decoder details and caller-supplied error chains available for diagnosis. Strip URLs from direct reqwest errors. Callers own redaction inside their wrappers. Use `Utf8Error` for invalid text because it retains the location without retaining the payload.
