use corgi_http::macros::Endpoint;

#[derive(Endpoint)]
#[endpoint(GET "/items", output = ())]
struct BadQueryOption<'a> {
    #[endpoint(query, bogus)]
    q: &'a str,
}

fn main() {}
