use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "/files/100%", output = ())]
struct BadPercentPath;

fn main() {}
