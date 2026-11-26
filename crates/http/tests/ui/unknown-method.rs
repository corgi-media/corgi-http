use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(CONNECT "/tunnel", output = ())]
struct BadMethod;

fn main() {}
