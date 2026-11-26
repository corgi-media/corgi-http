use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "/items", output = ())]
struct BadHeaderFlag<'a> {
    #[endpoint(header = "x-token", bogus)]
    token: &'a str,
}

fn main() {}
