//! Procedural `#[derive(Endpoint)]` macro for `corgi-http`.
//!
//! Expands exclusively to public `::corgi_http` APIs (`UriBuilder`, `http`, `json`) so handwritten
//! endpoints, derived endpoints, and future code generators share identical runtime primitives.

use std::collections::HashSet;

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{
    Data, DeriveInput, Error, Expr, Fields, GenericArgument, Ident, LitStr, Path, PathArguments,
    Result, Token, Type, parse_macro_input, parse_quote,
};

const METHODS: &[&str] = &["GET", "HEAD", "OPTIONS", "POST", "PUT", "PATCH", "DELETE"];
const STRUCT_USAGE: &str = "expected #[endpoint(METHOD \"/path\", output = Type [, api = path::to::Api, max_response_bytes = N])]";

/// Derives `::corgi_http::Endpoint` for a struct annotated with `#[endpoint(...)]`.
#[proc_macro_derive(Endpoint, attributes(endpoint))]
pub fn derive_endpoint(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

struct StructSpec {
    method: Ident,
    path: LitStr,
    output: Type,
    api: Path,
    max_response_bytes: Option<Expr>,
}

impl Parse for StructSpec {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let method: Ident = input
            .parse()
            .map_err(|_| Error::new(Span::call_site(), STRUCT_USAGE))?;
        if !METHODS.iter().any(|allowed| method == allowed) {
            return Err(Error::new(
                method.span(),
                format!("expected one of {}", METHODS.join(", ")),
            ));
        }

        let path: LitStr = input
            .parse()
            .map_err(|_| Error::new(method.span(), STRUCT_USAGE))?;

        let mut output: Option<Type> = None;
        let mut api: Option<Path> = None;
        let mut max_response_bytes: Option<Expr> = None;

        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;

            if key == "output" {
                if output.is_some() {
                    return Err(Error::new(key.span(), "duplicate `output`"));
                }
                output = Some(input.parse()?);
            } else if key == "api" {
                if api.is_some() {
                    return Err(Error::new(key.span(), "duplicate `api`"));
                }
                api = Some(input.parse()?);
            } else if key == "max_response_bytes" {
                if max_response_bytes.is_some() {
                    return Err(Error::new(key.span(), "duplicate `max_response_bytes`"));
                }
                max_response_bytes = Some(input.parse()?);
            } else {
                return Err(Error::new(
                    key.span(),
                    "unknown key; expected `output`, `api`, or `max_response_bytes`",
                ));
            }
        }

        let Some(output) = output else {
            return Err(Error::new(path.span(), STRUCT_USAGE));
        };
        let api = api.unwrap_or_else(|| parse_quote!(::corgi_http::json::StdApi));

        Ok(Self {
            method,
            path,
            output,
            api,
            max_response_bytes,
        })
    }
}

struct ParamSpec {
    rename: Option<LitStr>,
    with: Option<Path>,
}

enum FieldRole {
    Path(ParamSpec),
    Query(ParamSpec),
    QueryMany(Option<LitStr>),
    QueryCsv(Option<LitStr>),
    Header { name: LitStr, sensitive: bool },
    Body,
}

impl Parse for FieldRole {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let role: Ident = input.parse()?;
        if role == "path" {
            return Ok(Self::Path(parse_param_spec(input, false)?));
        }
        if role == "query" {
            return Ok(Self::Query(parse_param_spec(input, true)?));
        }
        if role == "query_many" {
            return Ok(Self::QueryMany(parse_optional_key(input)?));
        }
        if role == "query_csv" {
            return Ok(Self::QueryCsv(parse_optional_key(input)?));
        }
        if role == "header" {
            input.parse::<Token![=]>()?;
            let name: LitStr = input.parse()?;
            let normalized = validate_and_lowercase_header(&name)?;
            let mut sensitive = is_default_sensitive_header(&normalized);
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
                if !input.is_empty() {
                    let flag: Ident = input.parse()?;
                    if flag != "sensitive" {
                        return Err(Error::new(
                            flag.span(),
                            "expected `sensitive` after `header = \"...\"`",
                        ));
                    }
                    if !input.is_empty() {
                        return Err(input.error("unexpected tokens after `sensitive`"));
                    }
                    sensitive = true;
                }
            }
            return Ok(Self::Header {
                name: LitStr::new(&normalized, name.span()),
                sensitive,
            });
        }
        if role == "body" {
            if !input.is_empty() {
                return Err(input.error("`body` takes no arguments"));
            }
            return Ok(Self::Body);
        }
        Err(Error::new(
            role.span(),
            "expected `path`, `query`, `query_many`, `query_csv`, `header = \"...\"`, or `body`",
        ))
    }
}

fn is_default_sensitive_header(name: &str) -> bool {
    matches!(
        name,
        "authorization" | "proxy-authorization" | "cookie" | "set-cookie" | "x-api-key"
    )
}

fn parse_param_spec(input: ParseStream<'_>, is_query: bool) -> Result<ParamSpec> {
    let rename = if input.peek(Token![=]) {
        input.parse::<Token![=]>()?;
        let lit: LitStr = input.parse()?;
        if is_query && lit.value().is_empty() {
            return Err(Error::new(
                lit.span(),
                "query parameter key must not be empty",
            ));
        }
        Some(lit)
    } else {
        None
    };

    let mut with = None;
    while !input.is_empty() {
        input.parse::<Token![,]>()?;
        if input.is_empty() {
            break;
        }
        let key: Ident = input.parse()?;
        if key != "with" {
            return Err(Error::new(key.span(), "expected `with = path::to::fn`"));
        }
        if with.is_some() {
            return Err(Error::new(key.span(), "duplicate `with`"));
        }
        input.parse::<Token![=]>()?;
        with = Some(input.parse()?);
    }

    Ok(ParamSpec { rename, with })
}

fn parse_optional_key(input: ParseStream<'_>) -> Result<Option<LitStr>> {
    let key = if input.peek(Token![=]) {
        input.parse::<Token![=]>()?;
        let lit: LitStr = input.parse()?;
        if lit.value().is_empty() {
            return Err(Error::new(
                lit.span(),
                "query parameter key must not be empty",
            ));
        }
        Some(lit)
    } else {
        None
    };
    if !input.is_empty() {
        return Err(input.error("unexpected trailing tokens in #[endpoint(...)]"));
    }
    Ok(key)
}

fn validate_and_lowercase_header(lit: &LitStr) -> Result<String> {
    let val = lit.value();
    if val.is_empty()
        || !val.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err(Error::new(lit.span(), "invalid HTTP header name"));
    }
    Ok(val.to_ascii_lowercase())
}

enum TemplatePart {
    Literal(String),
    Placeholder(String),
}

struct ParsedField<'a> {
    ident: &'a Ident,
    ty: &'a Type,
    role: Option<FieldRole>,
}

fn expand(input: &DeriveInput) -> Result<TokenStream2> {
    let spec = parse_struct_spec(input)?;
    let raw_fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => named.named.iter().collect::<Vec<_>>(),
            Fields::Unit => Vec::new(),
            Fields::Unnamed(unnamed) => {
                return Err(Error::new(
                    unnamed.span(),
                    "tuple structs are not supported",
                ));
            }
        },
        _ => {
            return Err(Error::new(
                input.ident.span(),
                "#[derive(Endpoint)] supports structs only",
            ));
        }
    };

    let mut parsed_fields = Vec::with_capacity(raw_fields.len());
    for field in raw_fields {
        let ident = field
            .ident
            .as_ref()
            .ok_or_else(|| Error::new(field.span(), "unnamed field"))?;
        let mut attrs = field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("endpoint"));
        let role = attrs
            .next()
            .map(|attr| attr.parse_args::<FieldRole>())
            .transpose()?;
        if let Some(dup) = attrs.next() {
            return Err(Error::new(
                dup.span(),
                "at most one #[endpoint(...)] per field",
            ));
        }
        parsed_fields.push(ParsedField {
            ident,
            ty: &field.ty,
            role,
        });
    }

    let template_parts = parse_path_template(&spec.path)?;
    let mut placeholders_in_path = HashSet::new();
    for part in &template_parts {
        if let TemplatePart::Placeholder(name) = part {
            if !placeholders_in_path.insert(name.clone()) {
                return Err(Error::new(
                    spec.path.span(),
                    format!("duplicate path placeholder `{{{name}}}`"),
                ));
            }
        }
    }

    let mut explicit_path_bindings: Vec<(String, usize)> = Vec::new();
    for (idx, pf) in parsed_fields.iter().enumerate() {
        if let Some(FieldRole::Path(spec)) = &pf.role {
            let target_name = spec
                .rename
                .as_ref()
                .map_or_else(|| strip_raw_prefix(pf.ident), LitStr::value);
            let span = spec
                .rename
                .as_ref()
                .map_or_else(|| pf.ident.span(), LitStr::span);
            if !placeholders_in_path.contains(&target_name) {
                return Err(Error::new(
                    span,
                    format!("placeholder `{{{target_name}}}` does not appear in path"),
                ));
            }
            if explicit_path_bindings
                .iter()
                .any(|(n, _)| n == &target_name)
            {
                return Err(Error::new(
                    span,
                    format!("multiple fields bind path placeholder `{{{target_name}}}`"),
                ));
            }
            explicit_path_bindings.push((target_name, idx));
        }
    }

    let mut bound_path_indices = HashSet::new();
    let mut uri_chain = Vec::new();

    for part in &template_parts {
        match part {
            TemplatePart::Literal(lit) => {
                uri_chain.push(quote! { .literal(#lit) });
            }
            TemplatePart::Placeholder(placeholder) => {
                let field_idx = if let Some((_, idx)) = explicit_path_bindings
                    .iter()
                    .find(|(name, _)| name == placeholder)
                {
                    *idx
                } else {
                    let matching = parsed_fields
                        .iter()
                        .enumerate()
                        .find(|(_, pf)| strip_raw_prefix(pf.ident) == *placeholder);
                    let Some((idx, pf)) = matching else {
                        return Err(Error::new(
                            spec.path.span(),
                            format!("no struct field matches path placeholder `{{{placeholder}}}`"),
                        ));
                    };
                    if pf.role.is_some() {
                        return Err(Error::new(
                            pf.ident.span(),
                            format!(
                                "field `{}` matches path placeholder `{{{placeholder}}}` and cannot also have another role",
                                pf.ident
                            ),
                        ));
                    }
                    idx
                };
                bound_path_indices.insert(field_idx);
                let pf = &parsed_fields[field_idx];
                let ident = pf.ident;
                let with_fn = match &pf.role {
                    Some(FieldRole::Path(spec)) => spec.with.as_ref(),
                    _ => None,
                };
                if let Some(with_fn) = with_fn {
                    uri_chain.push(quote! { .segment(&#with_fn(&self.#ident)) });
                } else {
                    uri_chain.push(quote_spanned!(pf.ty.span()=> .segment(&self.#ident)));
                }
            }
        }
    }

    let api = &spec.api;
    let mut header_names = HashSet::new();
    let mut header_statements = Vec::new();
    let mut body_expr: Option<TokenStream2> = None;

    for (idx, pf) in parsed_fields.iter().enumerate() {
        let ident = pf.ident;
        let default_key = strip_raw_prefix(ident);
        match &pf.role {
            Some(FieldRole::Path(_)) => {}
            None if bound_path_indices.contains(&idx) => {}
            None => {
                return Err(Error::new(
                    ident.span(),
                    "unbound field; reference it in `path` or annotate with #[endpoint(query | query_many | query_csv | header = \"...\" | body)]",
                ));
            }
            Some(FieldRole::Query(spec)) => {
                let key = spec.rename.as_ref().map_or(default_key, LitStr::value);
                if let Some(with_fn) = &spec.with {
                    uri_chain.push(if is_option_type(pf.ty) {
                        let val = Ident::new("__corgi_value", Span::mixed_site());
                        quote! {
                            .query_opt(
                                #key,
                                ::core::option::Option::map(
                                    ::core::option::Option::as_ref(&self.#ident),
                                    |#val| #with_fn(#val),
                                ),
                            )
                        }
                    } else {
                        quote! { .query(#key, &#with_fn(&self.#ident)) }
                    });
                } else {
                    uri_chain.push(if is_option_type(pf.ty) {
                        quote_spanned!(pf.ty.span()=> .query_opt(#key, self.#ident.as_ref()))
                    } else {
                        quote_spanned!(pf.ty.span()=> .query(#key, &self.#ident))
                    });
                }
            }
            Some(FieldRole::QueryMany(rename)) => {
                let key = rename.as_ref().map_or(default_key, LitStr::value);
                uri_chain.push(if is_option_type(pf.ty) {
                    quote_spanned!(pf.ty.span()=> .query_many_opt(#key, self.#ident.as_ref()))
                } else {
                    quote_spanned!(pf.ty.span()=> .query_many(#key, &self.#ident))
                });
            }
            Some(FieldRole::QueryCsv(rename)) => {
                let key = rename.as_ref().map_or(default_key, LitStr::value);
                uri_chain.push(if is_option_type(pf.ty) {
                    quote_spanned!(pf.ty.span()=> .query_csv_opt(#key, self.#ident.as_ref()))
                } else {
                    quote_spanned!(pf.ty.span()=> .query_csv(#key, &self.#ident))
                });
            }
            Some(FieldRole::Header {
                name: hname,
                sensitive,
            }) => {
                if !header_names.insert(hname.value()) {
                    let header = hname.value();
                    return Err(Error::new(
                        hname.span(),
                        format!("multiple fields bind request header `{header}`"),
                    ));
                }
                let mut_kw = sensitive.then(|| quote!(mut));
                let mark_sensitive = sensitive.then(|| quote!(hv.set_sensitive(true);));
                header_statements.push(if is_option_type(pf.ty) {
                    quote_spanned!(pf.ty.span()=>
                        if let ::core::option::Option::Some(value) = &self.#ident {
                            let #mut_kw hv = ::corgi_http::uri::header_value(value)
                                .map_err(<#api as ::corgi_http::json::Api>::http_error)?;
                            #mark_sensitive
                            req.headers_mut().insert(
                                ::corgi_http::http::HeaderName::from_static(#hname),
                                hv,
                            );
                        }
                    )
                } else {
                    quote_spanned!(pf.ty.span()=>
                        {
                            let #mut_kw hv = ::corgi_http::uri::header_value(&self.#ident)
                                .map_err(<#api as ::corgi_http::json::Api>::http_error)?;
                            #mark_sensitive
                            req.headers_mut().insert(
                                ::corgi_http::http::HeaderName::from_static(#hname),
                                hv,
                            );
                        }
                    )
                });
            }
            Some(FieldRole::Body) => {
                if body_expr.is_some() {
                    return Err(Error::new(
                        ident.span(),
                        "at most one #[endpoint(body)] field is allowed",
                    ));
                }
                body_expr = Some(quote_spanned!(pf.ty.span()=>
                    ::core::option::Option::Some(::corgi_http::json::encode_body::<#api, _>(&self.#ident)?)
                ));
            }
        }
    }

    let body_arg = body_expr.unwrap_or_else(|| quote!(::core::option::Option::None));
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let method = &spec.method;
    let output = &spec.output;

    let max_bytes_fn = spec.max_response_bytes.as_ref().map(|expr| {
        quote! {
            fn max_response_bytes(&self) -> usize {
                #expr
            }
        }
    });

    let build_request = if header_statements.is_empty() {
        quote! {
            ::corgi_http::json::request::<#api>(
                ::corgi_http::http::Method::#method,
                uri,
                #body_arg,
            )
        }
    } else {
        quote! {
            let mut req = ::corgi_http::json::request::<#api>(
                ::corgi_http::http::Method::#method,
                uri,
                #body_arg,
            )?;
            #(#header_statements)*
            ::core::result::Result::Ok(req)
        }
    };

    Ok(quote! {
        impl #impl_generics ::corgi_http::Endpoint for #name #ty_generics #where_clause {
            type Output = #output;
            type Error = <#api as ::corgi_http::json::Api>::Error;

            #max_bytes_fn

            fn request(&self) -> ::core::result::Result<::corgi_http::Request, Self::Error> {
                let uri = ::corgi_http::UriBuilder::default()
                    #(#uri_chain)*;
                #build_request
            }

            fn parse(
                &self,
                response: ::corgi_http::Response<::corgi_http::bytes::Bytes>,
            ) -> ::core::result::Result<Self::Output, Self::Error> {
                ::corgi_http::json::parse_response::<#api, #output>(response)
            }
        }
    })
}

fn parse_struct_spec(input: &DeriveInput) -> Result<StructSpec> {
    let mut attrs = input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("endpoint"));
    let first = attrs
        .next()
        .ok_or_else(|| Error::new(input.ident.span(), STRUCT_USAGE))?;
    if let Some(extra) = attrs.next() {
        return Err(Error::new(
            extra.span(),
            "at most one #[endpoint(...)] attribute per struct",
        ));
    }
    first.parse_args::<StructSpec>()
}

fn parse_path_template(path_lit: &LitStr) -> Result<Vec<TemplatePart>> {
    let raw = path_lit.value();
    let err = |msg: String| Error::new(path_lit.span(), msg);
    if !raw.starts_with('/') {
        return Err(err("endpoint path must start with `/`".into()));
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(err(
            "endpoint path must not contain `?` or `#`; use #[endpoint(query)] fields".into(),
        ));
    }

    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut chars = raw.chars();

    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                let mut placeholder = String::new();
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    placeholder.push(inner);
                }
                if !closed || !is_placeholder_name(&placeholder) {
                    return Err(err(format!(
                        "invalid path placeholder `{{{placeholder}`; expected `{{name}}`"
                    )));
                }
                if !literal.is_empty() {
                    parts.push(TemplatePart::Literal(core::mem::take(&mut literal)));
                }
                parts.push(TemplatePart::Placeholder(placeholder));
            }
            '}' => return Err(err("unmatched `}` in endpoint path".into())),
            '%' => match (chars.next(), chars.next()) {
                (Some(hi), Some(lo)) if hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit() => {
                    literal.push('%');
                    literal.push(hi);
                    literal.push(lo);
                }
                _ => {
                    return Err(err(
                        "invalid percent-encoding in endpoint path; expected `%XX`".into(),
                    ));
                }
            },
            c if c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:@/".contains(c) => literal.push(c),
            c => return Err(err(format!("character `{c}` is not valid in a URI path"))),
        }
    }

    if !literal.is_empty() {
        parts.push(TemplatePart::Literal(literal));
    }
    Ok(parts)
}

fn is_placeholder_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn strip_raw_prefix(ident: &Ident) -> String {
    let s = ident.to_string();
    match s.strip_prefix("r#") {
        Some(stripped) => stripped.to_owned(),
        None => s,
    }
}

fn is_option_type(ty: &Type) -> bool {
    let Type::Path(type_path) = ty else {
        return false;
    };
    type_path.qself.is_none()
        && type_path.path.segments.last().is_some_and(|segment| {
            segment.ident == "Option"
                && matches!(
                    &segment.arguments,
                    PathArguments::AngleBracketed(args)
                        if args.args.len() == 1
                            && matches!(args.args.first(), Some(GenericArgument::Type(_)))
                )
        })
}
