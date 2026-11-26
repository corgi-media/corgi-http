//! Compile-fail diagnostics emitted directly by `corgi-http-macros`.

#[test]
fn endpoint_derive_diagnostics() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/*.rs");
}
