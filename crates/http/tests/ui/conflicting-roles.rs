use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(POST "/movies/{id}", output = ())]
struct Conflicting {
    #[endpoint(query)]
    id: u64,
    #[endpoint(body)]
    first: u8,
    #[endpoint(body)]
    second: u8,
}

fn main() {}
