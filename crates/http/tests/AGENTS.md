# tests

- Never access external networks; `transports.rs` binds `127.0.0.1:0` with an in-process loopback HTTP server.
- `derive.rs` verifies `#[derive(Endpoint)]` offline against `UriBuilder` and stub transports.
- `ui/` snapshots only diagnostics produced by `corgi-http-macros`; refresh snapshots with `TRYBUILD=overwrite cargo test -p corgi-http --features macros --test ui` and review every `.stderr` diff.
