# HTTP library

- In public signatures outside integration modules, use crate types or types from `std`, `core`, `http`, `http-body`, `bytes`, and `futures-core`. Keep client dependencies optional with their default features disabled so callers choose TLS and connection policy.
- Return every received HTTP status as a response. The endpoint parser owns status interpretation. Keep error `Display` lowercase without a trailing period, describing only this layer's failure, and expose wrapped causes through `Error::source`.
- Middleware that needs timers or quotas takes them from the caller. Replay a request only when `Body::try_clone` succeeds. Preserve streaming uploads.
