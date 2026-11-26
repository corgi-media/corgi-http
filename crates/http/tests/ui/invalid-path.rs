use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "missing-leading-slash?x=1", output = ())]
struct BadPath;

fn main() {}
