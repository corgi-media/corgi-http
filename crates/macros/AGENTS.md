# corgi-http-macros

- Expanded code references items only by absolute paths (`::corgi_http::...`, `::core::...`) and never emits `use` items or calls `#[doc(hidden)]` internals.
- Expanded code never calls `unwrap`, `expect`, or `panic!`; all runtime failures map through `<Api as ::corgi_http::json::Api>::Error`.
- Reject invalid syntax with `syn::Error` spanned to the offending tokens; never panic inside the procedural macro.
- Cover every accepted attribute form in `crates/http/tests/derive.rs` and every macro-level diagnostic in `crates/http/tests/ui/`.
