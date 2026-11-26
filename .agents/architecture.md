<!-- Read when: Adding or changing a public item, feature, or codegen boundary. -->
# Architecture

## Crate boundaries

`corgi-http` owns the HTTP contracts and optional transport integrations. This lets it implement `Transport` directly for supported HTTP clients. `corgi-http-macros` owns the derive. Its generated code uses the same public `UriBuilder` and `json` helpers available to handwritten endpoints and code generators. The derive uses `json::StdApi` by default and accepts a custom `api = ...`.

## Shared client

A host can store a `Client` in application state. Each plugin can clone that handle and use `Client::with` to add middleware such as `BaseUrl` or authentication. The derived handles continue to use the same underlying transport and reuse its connection pool when it has one.

## Request and response flow

1. `Endpoint::request` builds an origin-form `Request<Body>` without I/O.
2. Middleware added last runs first. In `client.with(auth).with(base_url)`, `BaseUrl` resolves the destination before `auth` validates it.
3. `send` returns the response headers and a `Body`, which may be streamed. The underlying client controls its own retries and redirects.
4. `execute` collects the response body before calling `Endpoint::parse`. The per-endpoint limit defaults to 16 MiB and applies to all response statuses. Exceeding it produces `CallError::Http` with `ErrorKind::BodyTooLarge`.
5. Request construction and response parsing failures are `CallError::Endpoint`. Transport, middleware, and body collection failures are `CallError::Http`.
