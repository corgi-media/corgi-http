# HTTP tests

- Keep tests offline. Use the in-process loopback server in `transports.rs` for wire behavior and the stub transport in `derive.rs` for parity with handwritten endpoints.
- Snapshot only diagnostics emitted by the macro. To refresh them, run `TRYBUILD=overwrite cargo test -p corgi-http --features macros --test ui` and review each changed `.stderr` file.
