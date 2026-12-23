#![forbid(unsafe_code)]
//! Compile-time registration sugar. The generated code calls Api::route.
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Tokens};
use proc_macro_crate::{crate_name, FoundCrate};
use quote::{quote, ToTokens};
use std::collections::BTreeSet;
use syn::{
    parse::{Parse, ParseStream, Parser},
    parse_macro_input, parse_quote,
    punctuated::Punctuated,
    DeriveInput, Error, Expr, FnArg, GenericArgument, Ident, ItemFn, LitInt, LitStr, Path,
    PathArguments, ReturnType, Token, Type,
};

// Resolve Cargo's dependency key, including `package = "apikit-rs"` aliases and
// workspace inheritance. Itself uses the facade's self-alias so expansion also
// works in an integration-test target, where `crate` is the test crate.
fn facade_path() -> syn::Result<Tokens> {
    match crate_name("apikit-rs") {
        Ok(FoundCrate::Itself) => Ok(quote!(::apikit_rs)),
        Ok(FoundCrate::Name(name)) => {
            // Cargo aliases may be Rust keywords, imported as raw identifiers.
            let ident = dependency_ident(&name)?;
            Ok(quote!(::#ident))
        }
        Err(_) => Err(Error::new(
            Span::call_site(),
            "APIKit macros require a direct apikit-rs dependency (renamed dependencies are supported)",
        )),
    }
}

fn dependency_ident(name: &str) -> syn::Result<Ident> {
    syn::parse_str(name).or_else(|_| syn::parse_str(&format!("r#{name}")))
}

#[derive(Default)]
struct Options {
    method: Option<Ident>,
    path: Option<LitStr>,
    access: Option<Ident>,
    permission: Option<LitStr>,
    status: Option<LitInt>,
    version: Option<LitInt>,
    operation_id: Option<LitStr>,
    summary: Option<LitStr>,
    policy: Option<LitStr>,
    security: Option<Ident>,
    api_key: Option<LitStr>,
    cookie: Option<LitStr>,
    csrf: Option<LitStr>,
    protocol_transition: bool,
    private_no_store: bool,
    errors: Vec<LitInt>,
    deprecated: bool,
    smoke: Option<Expr>,
}

impl Options {
    fn parse(tokens: Tokens) -> syn::Result<Self> {
        let mut options = Self::default();
        let mut seen = BTreeSet::new();
        syn::meta::parser(|meta| {
            let Some(key) = meta.path.get_ident() else {
                return Err(meta.error("expected an endpoint metadata key"));
            };
            if !seen.insert(key.to_string()) {
                return Err(meta.error("duplicate endpoint metadata"));
            }
            match key.to_string().as_str() {
                "method" => options.method = Some(meta.value()?.parse()?),
                "path" => options.path = Some(meta.value()?.parse()?),
                "access" => options.access = Some(meta.value()?.parse()?),
                "permission" => options.permission = Some(meta.value()?.parse()?),
                "status" => options.status = Some(meta.value()?.parse()?),
                "version" => options.version = Some(meta.value()?.parse()?),
                "operation_id" => options.operation_id = Some(meta.value()?.parse()?),
                "summary" => options.summary = Some(meta.value()?.parse()?),
                "policy" => options.policy = Some(meta.value()?.parse()?),
                "security" => options.security = Some(meta.value()?.parse()?),
                "api_key" => options.api_key = Some(meta.value()?.parse()?),
                "cookie" => options.cookie = Some(meta.value()?.parse()?),
                "csrf" => options.csrf = Some(meta.value()?.parse()?),
                "protocol_transition" => options.protocol_transition = true,
                "private_no_store" => options.private_no_store = true,
                "smoke" => options.smoke = Some(meta.value()?.parse()?),
                "deprecated" => options.deprecated = true,
                "errors" => {
                    let content;
                    syn::parenthesized!(content in meta.input);
                    options.errors = Punctuated::<LitInt, Token![,]>::parse_terminated(&content)?
                        .into_iter()
                        .collect();
                }
                _ => return Err(meta.error("unknown endpoint metadata")),
            }
            Ok(())
        })
        .parse2(tokens)?;
        Ok(options)
    }
}

fn captures(path: &LitStr) -> syn::Result<Vec<String>> {
    let value = path.value();
    if value == "/" {
        return Ok(Vec::new());
    }
    let invalid = || Error::new_spanned(path, "unsupported managed route path");
    if !value.starts_with('/')
        || value.ends_with('/')
        || matches!(value.as_str(), "/health/live" | "/health/ready")
    {
        return Err(invalid());
    }
    let mut names = Vec::new();
    for segment in value[1..].split('/') {
        if let Some(name) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            if name.is_empty()
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || names.iter().any(|existing| existing == name)
            {
                return Err(invalid());
            }
            names.push(name.to_owned());
        } else if segment.is_empty()
            || matches!(segment, "." | "..")
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'~'))
        {
            return Err(invalid());
        }
    }
    Ok(names)
}

fn type_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(p) if p.qself.is_none() => p.path.segments.last().map(|s| s.ident.to_string()),
        _ => None,
    }
}

fn type_args(ty: &Type) -> Vec<&Type> {
    let Type::Path(path) = ty else {
        return Vec::new();
    };
    let Some(segment) = path.path.segments.last() else {
        return Vec::new();
    };
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return Vec::new();
    };
    args.args
        .iter()
        .filter_map(|arg| match arg {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .collect()
}

fn one_arg(ty: &Type) -> syn::Result<&Type> {
    let args = type_args(ty);
    if args.len() != 1 {
        return Err(Error::new_spanned(ty, "expected one concrete schema type"));
    }
    Ok(args[0])
}

fn response_type(output: &ReturnType) -> syn::Result<Option<&Type>> {
    let ReturnType::Type(_, ty) = output else {
        return Ok(None);
    };
    match type_name(ty).as_deref() {
        Some("ApiResult") => Ok(Some(one_arg(ty)?)),
        Some("Result") => {
            let args = type_args(ty);
            if args.len() != 2 || type_name(args[1]).as_deref() != Some("ApiError") {
                return Err(Error::new_spanned(
                    ty,
                    "use ApiResult<T> or Result<T, ApiError>",
                ));
            }
            Ok(Some(args[0]))
        }
        _ => Ok(Some(ty)),
    }
}

fn is_text_type(ty: &Type) -> bool {
    type_name(ty).as_deref() == Some("String")
        || matches!(ty, Type::Reference(reference)
            if reference.mutability.is_none()
                && reference.lifetime.as_ref().is_some_and(|lifetime| lifetime.ident == "static")
                && type_name(&reference.elem).as_deref() == Some("str"))
}

fn response_steps(
    output: &ReturnType,
    status: u16,
    span: &Ident,
    facade: &Tokens,
) -> syn::Result<Tokens> {
    let mut ty = response_type(output)?;
    let mut dynamic = false;
    if let Some(Type::Tuple(tuple)) = ty {
        match tuple.elems.len() {
            2 if type_name(&tuple.elems[0]).as_deref() == Some("StatusCode") => {
                dynamic = true;
                ty = Some(&tuple.elems[1]);
            }
            2 if type_name(&tuple.elems[0]).as_deref() == Some("HeaderMap") => {
                ty = Some(&tuple.elems[1]);
            }
            3 if type_name(&tuple.elems[0]).as_deref() == Some("StatusCode")
                && type_name(&tuple.elems[1]).as_deref() == Some("HeaderMap") =>
            {
                dynamic = true;
                ty = Some(&tuple.elems[2]);
            }
            _ => {}
        }
    }
    let bodyless = matches!(status, 204 | 205);
    if matches!(status, 302 | 303) && ty.and_then(type_name).as_deref() != Some("Redirect") {
        return Err(Error::new_spanned(
            span,
            "302/303 requires a native Redirect response",
        ));
    }
    match ty {
        Some(ty) if type_name(ty).as_deref() == Some("Redirect") => {
            if !matches!(status, 302 | 303) {
                return Err(Error::new_spanned(ty, "Redirect requires status = 302 or 303"));
            }
            if status == 302 && !dynamic {
                return Err(Error::new_spanned(ty, "Redirect::to returns 303; use (StatusCode, Redirect) for 302"));
            }
            Ok(quote!(let contract = contract.redirect();))
        }
        None => {
            if status != 200 {
                return Err(Error::new_spanned(span, "unit response requires status = 200"));
            }
            Ok(quote!())
        }
        Some(Type::Tuple(t)) if t.elems.is_empty() => {
            if !dynamic && status != 200 {
                return Err(Error::new_spanned(span, "unit response requires status = 200"));
            }
            Ok(quote!())
        }
        Some(ty) if type_name(ty).as_deref() == Some("StatusCode") && !dynamic => Ok(quote!()),
        Some(ty) if type_name(ty).as_deref() == Some("Json") => {
            if bodyless {
                return Err(Error::new_spanned(ty, "bodyless status cannot return JSON"));
            }
            if !dynamic && status != 200 {
                return Err(Error::new_spanned(ty, "Json<T> returns 200; use (StatusCode, Json<T>) for another status"));
            }
            let model = one_arg(ty)?;
            Ok(quote!(let contract = contract.response(#status, "application/json", #facade::response_schema::<#model>());))
        }
        Some(ty) if is_text_type(ty) => {
            if bodyless || (!dynamic && status != 200) {
                return Err(Error::new_spanned(ty, "text response requires 200 or a body-bearing status tuple"));
            }
            Ok(quote!(let contract = contract.response(#status, "text/plain", #facade::response_schema::<::std::string::String>());))
        }
        Some(ty) if type_name(ty).as_deref() == Some("Html") => {
            let body = one_arg(ty)?;
            if !is_text_type(body) {
                return Err(Error::new_spanned(body, "Html response requires String or &'static str"));
            }
            if bodyless || (!dynamic && status != 200) {
                return Err(Error::new_spanned(ty, "HTML response requires 200 or a body-bearing status tuple"));
            }
            Ok(quote!(let contract = contract.response(#status, "text/html", #facade::response_schema::<::std::string::String>());))
        }
        Some(ty) => Err(Error::new_spanned(ty, "unsupported response type; use Json<T>, text, Html, StatusCode, (), supported header/status tuples, or the explicit Api builder")),
    }
}

fn take_api_context(arg: &mut syn::PatType, access: &str) -> syn::Result<bool> {
    let mut markers = arg
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("api_context"));
    let Some(marker) = markers.next() else {
        return Ok(false);
    };
    if let Some(duplicate) = markers.next() {
        return Err(Error::new_spanned(
            duplicate,
            "duplicate api_context marker",
        ));
    }
    if !matches!(marker.meta, syn::Meta::Path(_)) {
        return Err(Error::new_spanned(
            marker,
            "api_context does not accept arguments",
        ));
    }
    if access == "public" {
        return Err(Error::new_spanned(
            &arg.ty,
            "api_context requires protected access",
        ));
    }
    if !matches!(arg.ty.as_ref(), Type::Path(path) if path.qself.is_none())
        || matches!(
            type_name(&arg.ty).as_deref(),
            Some(
                "Option"
                    | "Json"
                    | "ValidatedJson"
                    | "Path"
                    | "ValidatedPath"
                    | "Query"
                    | "ValidatedQuery"
                    | "RequestHeader"
                    | "OptionalRequestHeader"
                    | "HeaderMap"
                    | "Method"
                    | "Uri"
                    | "Request"
                    | "Body"
                    | "Bytes"
                    | "String"
                    | "RawQuery"
                    | "RawPathParams"
                    | "Form"
                    | "RawForm"
                    | "Multipart"
                    | "State"
                    | "Extension"
                    | "FromScope"
                    | "AuthenticatedRequest"
                    | "AuthenticatedContext"
            )
        )
    {
        return Err(Error::new_spanned(&arg.ty, "api_context requires a custom non-optional parts extractor; keep wire extractors explicit"));
    }
    arg.attrs
        .retain(|attr| !attr.path().is_ident("api_context"));
    Ok(true)
}

fn expand_endpoint(options: Options, mut func: ItemFn) -> syn::Result<Tokens> {
    let facade = facade_path()?;
    let name = &func.sig.ident;
    let missing = |key: &str| Error::new_spanned(name, format!("missing endpoint metadata: {key}"));
    let method = options.method.ok_or_else(|| missing("method"))?;
    let path = options.path.ok_or_else(|| missing("path"))?;
    let access = options.access.ok_or_else(|| missing("access"))?;
    let status = options.status.ok_or_else(|| missing("status"))?;
    let operation = options
        .operation_id
        .ok_or_else(|| missing("operation_id"))?;
    let summary = options.summary.ok_or_else(|| missing("summary"))?;
    if operation.value().trim().is_empty() || summary.value().trim().is_empty() {
        return Err(Error::new_spanned(
            name,
            "operation_id and summary must be nonempty",
        ));
    }
    if func.sig.asyncness.is_none()
        || !func.sig.generics.params.is_empty()
        || func.sig.unsafety.is_some()
        || func.sig.abi.is_some()
    {
        return Err(Error::new_spanned(
            name,
            "endpoint must be a safe, non-generic async function",
        ));
    }
    let method_variant = match method.to_string().as_str() {
        "GET" => quote!(Get),
        "POST" => quote!(Post),
        "PUT" => quote!(Put),
        "PATCH" => quote!(Patch),
        "DELETE" => quote!(Delete),
        _ => {
            return Err(Error::new_spanned(
                method,
                "unsupported managed HTTP method",
            ))
        }
    };
    let status_value = status.base10_parse::<u16>()?;
    if !(200..300).contains(&status_value) && !matches!(status_value, 302 | 303) {
        return Err(Error::new_spanned(
            status,
            "endpoint success status must be 2xx or a 302/303 Redirect",
        ));
    }
    let access_name = access.to_string();
    let access_value = match (access_name.as_str(), options.permission) {
        ("public", None) => quote!(#facade::Access::Public),
        ("authenticated", None) => quote!(#facade::Access::Authenticated),
        ("permission", Some(permission)) if !permission.value().trim().is_empty() => {
            quote!(#facade::Access::Permission(#permission.into()))
        }
        _ => return Err(Error::new_spanned(access, "access must be public, authenticated, or permission with a nonempty permission literal")),
    };
    let csrf = options
        .csrf
        .map(|header| quote!(let contract = contract.csrf(#header);));
    if csrf.is_some() && options.cookie.is_none() {
        return Err(Error::new_spanned(
            name,
            "CSRF requires explicit cookie authentication",
        ));
    }
    let protocol_transition = options
        .protocol_transition
        .then(|| quote!(let contract = contract.protocol_transition();));
    let private_no_store = options
        .private_no_store
        .then(|| quote!(let contract = contract.private_no_store();));
    let security = match (access_name.as_str(), options.security, options.api_key, options.cookie) {
        ("public", None, None, None) => quote!(),
        ("public", _, _, _) => {
            return Err(Error::new_spanned(
                name,
                "public endpoint cannot declare a security scheme",
            ))
        }
        (_, Some(scheme), None, None) if scheme == "bearer" => {
            quote!(let contract = contract.security(#facade::SecurityScheme::Bearer);)
        }
        (_, None, Some(header), None)
            if !header.value().is_empty()
                && header
                    .value()
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
        {
            quote!(let contract = contract.security(#facade::SecurityScheme::ApiKeyHeader { name: #header.into() });)
        }
        (_, None, None, Some(cookie)) if !cookie.value().is_empty()
            && cookie.value().len() <= 128
            && cookie.value().bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            quote!(let contract = contract.security(#facade::SecurityScheme::Cookie { name: #cookie.into() });)
        }
        _ => {
            return Err(Error::new_spanned(
                name,
                "protected endpoint requires security = bearer, api_key = \"Header-Name\", or cookie = \"Cookie-Name\"",
            ))
        }
    };

    let names = captures(&path)?;
    let mut request = None;
    let mut query = None;
    let mut path_type = None;
    let mut headers = Vec::new();
    let mut contexts = Vec::new();
    let mut requires_verified_principal = false;
    let mut requires_authenticated_context = false;
    let input_count = func.sig.inputs.len();
    for (index, arg) in func.sig.inputs.iter_mut().enumerate() {
        let FnArg::Typed(arg) = arg else {
            return Err(Error::new_spanned(arg, "endpoint must be a free function"));
        };
        if take_api_context(arg, &access_name)? {
            contexts.push(arg.ty.clone());
            requires_authenticated_context = true;
            continue;
        }
        let original = arg.ty.as_ref();
        let optional = type_name(original).as_deref() == Some("Option");
        let ty = if optional {
            one_arg(original)?
        } else {
            original
        };
        if optional && !matches!(type_name(ty).as_deref(), Some("Json" | "Extension")) {
            return Err(Error::new_spanned(
                original,
                "only Json<T> and Extension<T> support an optional extractor in endpoint macros",
            ));
        }
        match type_name(ty).as_deref() {
            Some("Json" | "ValidatedJson") => {
                if request.is_some() || index + 1 != input_count {
                    return Err(Error::new_spanned(
                        ty,
                        "JSON body extractor must be unique and last",
                    ));
                }
                if method == "GET" {
                    return Err(Error::new_spanned(
                        ty,
                        "GET endpoint cannot declare a JSON request body",
                    ));
                }
                request = Some((one_arg(ty)?, optional));
            }
            Some("Path" | "ValidatedPath") => {
                if path_type.replace(one_arg(ty)?).is_some() {
                    return Err(Error::new_spanned(ty, "duplicate path extractor"));
                }
            }
            Some("Query" | "ValidatedQuery") => {
                if query.replace(one_arg(ty)?).is_some() {
                    return Err(Error::new_spanned(ty, "duplicate query extractor"));
                }
            }
            Some("State" | "Extension" | "FromScope") => {
                one_arg(ty)?;
            }
            // Managed context contains no wire input or inferred authority.
            // Explicit route access still goes through the canonical validator.
            Some("AuthenticatedRequest") if type_args(ty).is_empty() => {
                if access_name == "public" {
                    return Err(Error::new_spanned(
                        ty,
                        "AuthenticatedRequest requires protected access",
                    ));
                }
                requires_verified_principal = true;
            }
            Some("AuthenticatedContext") => {
                one_arg(ty)?;
                if access_name == "public" {
                    return Err(Error::new_spanned(
                        ty,
                        "AuthenticatedContext requires protected access",
                    ));
                }
                requires_authenticated_context = true;
            }
            Some("RequestHeader" | "OptionalRequestHeader") => {
                headers.push((
                    one_arg(ty)?,
                    type_name(ty).as_deref() == Some("OptionalRequestHeader"),
                ));
            }
            // Request parts are handled by Axum. Arbitrary header requirements
            // remain an explicit application contract, never inferred here.
            Some("HeaderMap" | "Method" | "Uri") if type_args(ty).is_empty() => {}
            _ => {
                return Err(Error::new_spanned(
                    ty,
                    "unsupported extractor; use the explicit Api builder for custom extractors",
                ))
            }
        }
    }
    let mut steps = Vec::new();
    if let Some(version) = options.version {
        let major = version.base10_parse::<u16>()?;
        if major == 0 || path.value().split('/').nth(1) != Some(format!("v{major}").as_str()) {
            return Err(Error::new_spanned(
                version,
                "version must be a positive u16 matching the leading /vN path segment",
            ));
        }
        steps.push(quote!(let contract = contract.version(#facade::ApiVersion::new(#major).expect("validated API major version"));));
    }
    if let Some((model, optional)) = request {
        let method = if optional {
            quote!(optional_request_json)
        } else {
            quote!(request_json)
        };
        steps.push(quote!(let contract = contract.#method(#facade::request_schema::<#model>());));
    }
    if let Some(model) = query {
        steps.push(quote!(let contract = contract.query(#facade::request_schema::<#model>());));
    }
    match (names.len(), path_type) {
        (0, None) => {}
        (0, Some(ty)) => {
            return Err(Error::new_spanned(
                ty,
                "path extractor requires a named capture",
            ))
        }
        (_, None) => {
            return Err(Error::new_spanned(
                path,
                "named route captures require a Path or ValidatedPath extractor",
            ))
        }
        (count, Some(ty)) => {
            match ty {
                Type::Tuple(tuple) if tuple.elems.len() == count => {
                    for (capture, model) in names.iter().zip(&tuple.elems) {
                        steps.push(quote!(let contract = contract.path_parameter(#capture, #facade::request_schema::<#model>());));
                    }
                }
                Type::Tuple(_) => {
                    return Err(Error::new_spanned(
                        ty,
                        "path tuple arity must match route captures",
                    ))
                }
                _ => {
                    // Schemars knows whether this is a scalar, transparent
                    // newtype or named object. The canonical registry checks
                    // property/capture correspondence before resource I/O.
                    steps.push(quote!(let contract = contract.path_model(#facade::request_schema::<#ty>());));
                }
            }
        }
    }
    steps.push(response_steps(
        &func.sig.output,
        status_value,
        name,
        &facade,
    )?);
    if requires_verified_principal {
        steps.push(quote!(let contract = contract.requires_verified_principal();));
    }
    if requires_authenticated_context {
        steps.push(quote!(let contract = contract.requires_authenticated_context();));
    }
    let mut error_codes = BTreeSet::new();
    for code in options.errors {
        let value = code.base10_parse::<u16>()?;
        if !(400..600).contains(&value) || !error_codes.insert(value) {
            return Err(Error::new_spanned(
                code,
                "error status must be unique and 4xx or 5xx",
            ));
        }
        steps.push(quote!(let contract = contract.problem(#value);));
    }
    if options.deprecated {
        steps.push(quote!(let contract = contract.deprecated();));
    }
    let policy = options
        .policy
        .map(|policy| quote!(let metadata = metadata.policy(#policy);));
    let smoke = options
        .smoke
        .map(|smoke| quote!(let metadata = metadata.smoke(#smoke);));
    let visibility = &func.vis;
    let context_bounds = (!contexts.is_empty()).then(|| quote! {
        fn __apikit_context_parts<T: #facade::axum::extract::FromRequestParts<#facade::AppState>>() {}
        #(__apikit_context_parts::<#contexts>();)*
    });
    let header_registrations: Vec<_> = headers.iter().map(|(header, optional)| {
        let registration = if *optional {
            quote!(optional_request_header)
        } else {
            quote!(request_header)
        };
        quote!(let api = api.#registration::<#header>(#facade::HttpMethod::#method_variant, #path);)
    }).collect();
    // A function and module can share a name (value and type namespaces).
    // Mirror conditional availability and visibility for cross-module registration.
    let cfgs: Vec<_> = func
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg"))
        .collect();
    Ok(quote! {
        #func
        #(#cfgs)*
        #[doc(hidden)]
        #visibility mod #name {
            #[allow(unused_imports)]
            use super::*;
            pub fn metadata() -> #facade::Endpoint {
                #context_bounds
                let contract = #facade::Contract::default().operation(#operation, #summary);
                #security
                #csrf
                #protocol_transition
                #private_no_store
                #(#steps)*
                let metadata = #facade::Endpoint::new(
                    #facade::HttpMethod::#method_variant, #path, #access_value, #status_value
                ).contract(contract);
                #policy
                #smoke
                metadata
            }
            pub fn register(api: #facade::Api) -> #facade::Api {
                let api = api.route(metadata(), super::#name);
                #(#header_registrations)*
                api
            }
            pub fn register_with_policy(
                api: #facade::Api,
                policy: &#facade::RoutePolicy,
            ) -> #facade::Api {
                let api = api.route_with_policy(metadata(), policy, super::#name);
                #(#header_registrations)*
                api
            }
        }
    })
}

#[proc_macro_attribute]
pub fn endpoint(args: TokenStream, input: TokenStream) -> TokenStream {
    let func = parse_macro_input!(input as ItemFn);
    Options::parse(args.into())
        .and_then(|options| expand_endpoint(options, func))
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

struct Routes {
    api: Expr,
    paths: Punctuated<Path, Token![,]>,
}
impl Parse for Routes {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let api = input.parse()?;
        input.parse::<Token![,]>()?;
        let paths = Punctuated::parse_terminated(input)?;
        Ok(Self { api, paths })
    }
}

#[proc_macro]
pub fn routes(input: TokenStream) -> TokenStream {
    let Routes { api, paths } = parse_macro_input!(input as Routes);
    if paths.is_empty() {
        return Error::new_spanned(api, "routes! requires at least one endpoint")
            .into_compile_error()
            .into();
    }
    let mut seen = BTreeSet::new();
    let mut registrations = Vec::new();
    for path in paths {
        if !seen.insert(path.to_token_stream().to_string()) {
            return Error::new_spanned(path, "duplicate endpoint in routes!")
                .into_compile_error()
                .into();
        }
        registrations.push(quote!(let api = #path::register(api);));
    }
    quote!({ let api = #api; #(#registrations)* api }).into()
}

struct PolicyRoutes {
    api: Expr,
    policy: Expr,
    paths: Punctuated<Path, Token![,]>,
}

impl Parse for PolicyRoutes {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let api = input.parse()?;
        input.parse::<Token![,]>()?;
        let policy = input.parse()?;
        input.parse::<Token![,]>()?;
        let paths = Punctuated::parse_terminated(input)?;
        Ok(Self { api, policy, paths })
    }
}

fn expand_policy_routes(routes: PolicyRoutes) -> syn::Result<Tokens> {
    let PolicyRoutes { api, policy, paths } = routes;
    if paths.is_empty() {
        return Err(Error::new_spanned(
            api,
            "routes_with_policy! requires at least one endpoint",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut registrations = Vec::new();
    for path in paths {
        if !seen.insert(path.to_token_stream().to_string()) {
            return Err(Error::new_spanned(
                path,
                "duplicate endpoint in routes_with_policy!",
            ));
        }
        registrations.push(quote!(let api = #path::register_with_policy(api, policy);));
    }
    // Evaluate both caller expressions before introducing local names. In
    // particular, a caller's policy can itself be named `api`.
    Ok(quote!({ let (api, policy) = (#api, #policy); #(#registrations)* api }))
}

/// Register typed endpoints with one explicit reusable RoutePolicy.
/// Endpoint access and named profiles remain unchanged and are checked by Api.
#[proc_macro]
pub fn routes_with_policy(input: TokenStream) -> TokenStream {
    expand_policy_routes(parse_macro_input!(input as PolicyRoutes))
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand_model(input: DeriveInput) -> syn::Result<Tokens> {
    let facade = facade_path()?;
    let name = input.ident;
    let mut generics = input.generics;
    let mut validator: Option<Path> = None;
    for attr in input
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("api_model"))
    {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("validate") || validator.is_some() {
                return Err(meta.error("expected one validate = path adapter"));
            }
            validator = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    // Delegate the actual Serde-aware schema derive to Schemars. There is no
    // second interpretation of fields or Serde attributes.
    generics
        .make_where_clause()
        .predicates
        .push(parse_quote!(Self: #facade::JsonSchema));
    // A concrete type can be asked at expansion whether it implements Validate:
    // method lookup prefers the by-value impl and falls back one autoref later.
    // A type parameter cannot, so generic models rely on the attribute alone.
    let concrete = !generics
        .params
        .iter()
        .any(|parameter| matches!(parameter, syn::GenericParam::Type(_)));
    let check = if validator.is_some() {
        Some(quote!(#facade::Validate::validate(self)))
    } else if concrete {
        Some(quote! {{
            struct Probe<'a, T>(&'a T);
            #[allow(dead_code)]
            trait Declared { fn check(&self) -> #facade::ApiResult<()>; }
            impl<T: #facade::Validate> Declared for Probe<'_, T> {
                fn check(&self) -> #facade::ApiResult<()> {
                    #facade::Validate::validate(self.0)
                }
            }
            #[allow(dead_code)]
            trait Undeclared { fn check(&self) -> #facade::ApiResult<()>; }
            impl<T> Undeclared for &Probe<'_, T> {
                fn check(&self) -> #facade::ApiResult<()> { ::core::result::Result::Ok(()) }
            }
            (&Probe(self)).check()
        }})
    } else {
        None
    };
    let check = check.map(|check| {
        quote! {
            fn check_model(&self) -> #facade::ApiResult<()> { #check }
        }
    });
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let validate = validator.map(|path| {
        quote! {
            impl #impl_generics #facade::Validate for #name #ty_generics #where_clause {
                fn validate(&self) -> #facade::ApiResult<()> {
                    #path(self)
                }
            }
        }
    });
    Ok(quote! {
        impl #impl_generics #facade::ApiModel for #name #ty_generics #where_clause {
            #check
        }
        #validate
    })
}

#[proc_macro_derive(ApiModel, attributes(api_model))]
pub fn api_model(input: TokenStream) -> TokenStream {
    expand_model(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_context_marker_is_explicit_protected_and_never_hides_wire_inputs() {
        fn parameter(tokens: Tokens) -> syn::PatType {
            let function: ItemFn = syn::parse2(quote!(fn handler(#tokens) {})).unwrap();
            match function.sig.inputs.into_iter().next().unwrap() {
                FnArg::Typed(argument) => argument,
                FnArg::Receiver(_) => unreachable!(),
            }
        }
        for argument in [
            quote!(#[api_context] #[api_context] context: SessionContext),
            quote!(#[api_context()] context: SessionContext),
            quote!(#[api_context = "ignored"] context: SessionContext),
            quote!(#[api_context] context: Option<SessionContext>),
            quote!(#[api_context] body: Json<String>),
            quote!(#[api_context] path: Path<String>),
            quote!(#[api_context] query: Query<String>),
            quote!(#[api_context] header: RequestHeader<Header>),
            quote!(#[api_context] body: axum::extract::Request),
        ] {
            let mut argument = parameter(argument);
            assert!(take_api_context(&mut argument, "authenticated").is_err());
        }
        let mut public = parameter(quote!(#[api_context] context: SessionContext));
        assert!(take_api_context(&mut public, "public").is_err());
        let mut marked =
            parameter(quote!(#[allow(unused_variables)] #[api_context] context: SessionContext));
        assert!(take_api_context(&mut marked, "authenticated").unwrap());
        assert_eq!(marked.attrs.len(), 1);
        assert!(marked.attrs[0].path().is_ident("allow"));
        assert!(!take_api_context(&mut marked, "authenticated").unwrap());
    }

    #[test]
    fn policy_routes_reject_empty_and_duplicate_endpoint_lists() {
        for input in [
            quote!(application, &policy,),
            quote!(application, &policy, a::get, a::get),
        ] {
            assert!(expand_policy_routes(syn::parse2(input).unwrap()).is_err());
        }
        assert!(expand_policy_routes(
            syn::parse2(quote!(application, &policy, a::get, b::get,)).unwrap()
        )
        .is_ok());
    }

    #[test]
    fn cargo_dependency_aliases_use_valid_rust_identifiers() {
        assert_eq!(dependency_ident("api_v2").unwrap().to_string(), "api_v2");
        assert_eq!(dependency_ident("type").unwrap().to_string(), "r#type");
        assert!(dependency_ident("not an identifier").is_err());
    }

    #[test]
    fn response_parts_preserve_body_and_declared_status_constraints() {
        let facade = quote!(::renamed_api);
        let name = Ident::new("handler", Span::call_site());
        for output in [
            parse_quote!(-> (HeaderMap, Json<String>)),
            parse_quote!(-> (StatusCode, HeaderMap, Json<String>)),
            parse_quote!(-> (StatusCode, HeaderMap, &'static str)),
            parse_quote!(-> Html<&'static str>),
        ] {
            assert!(response_steps(&output, 200, &name, &facade).is_ok());
            assert!(response_steps(&output, 204, &name, &facade).is_err());
            assert!(response_steps(&output, 205, &name, &facade).is_err());
        }
        let static_status: ReturnType = parse_quote!(-> (HeaderMap, Json<String>));
        assert!(response_steps(&static_status, 201, &name, &facade).is_err());
        let dynamic_status: ReturnType = parse_quote!(-> (StatusCode, HeaderMap, Json<String>));
        assert!(response_steps(&dynamic_status, 201, &name, &facade).is_ok());
    }

    #[test]
    fn unknown_response_shapes_never_generate_a_success_contract() {
        let facade = quote!(::renamed_api);
        let name = Ident::new("handler", Span::call_site());
        for output in [
            parse_quote!(-> Html<Vec<u8>>),
            parse_quote!(-> (StatusCode, Json<String>, HeaderMap)),
            parse_quote!(-> Option<Json<String>>),
            parse_quote!(-> Result<Json<String>, std::io::Error>),
            parse_quote!(-> impl IntoResponse),
        ] {
            assert!(response_steps(&output, 200, &name, &facade).is_err());
        }
    }
}
