<!-- Read when: Writing or reviewing code in `corgi-http` or `corgi-http-macros`. -->
# Conventions

## Public API and errors

- Public signatures outside feature-gated modules use only `std`/`core`, `http`, `http-body`, `bytes`, `futures-core`, and this crate's types. Feature dependency types appear only inside the module of the same name.
- Every public type implements `Debug`.
- Error `Display` describes only this layer's failure in lowercase without a trailing period. Expose wrapped causes through `Error::source` and `Error::downcast_ref`.

## Endpoints, transports, and middleware

- Endpoints build origin-form URIs (`/path?query`). `BaseUrl` validates that form before calling the inner transport.
- Return any HTTP response received from the underlying client as `Ok(Response)`, including 4xx and 5xx. Interpret the response status in `Endpoint::parse`.
- Inject timers or quota state from the caller into middleware that needs them.
- Middleware may replay a request only when `request.body().try_clone()` succeeds. Leave streaming uploads unbuffered.
