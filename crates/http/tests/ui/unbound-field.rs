use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "/movies", output = ())]
struct Unbound {
    orphan: u64,
}

fn main() {}
