use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "/items", output = ())]
struct DuplicateHeader<'a> {
    #[endpoint(header = "X-Trace-Id")]
    trace_id: &'a str,
    #[endpoint(header = "x-trace-id")]
    other_trace_id: Option<&'a str>,
}

fn main() {}
