use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "/items", output = ())]
struct InvalidHeaderName<'a> {
    #[endpoint(header = "X Trace")]
    trace: &'a str,
}

fn main() {}
