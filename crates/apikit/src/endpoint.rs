use axum::{
    http::{Method, Uri},
    routing::MethodFilter,
};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
    pub fn method(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
            Self::Put => Method::PUT,
            Self::Patch => Method::PATCH,
            Self::Delete => Method::DELETE,
        }
    }
    pub(crate) fn filter(self) -> MethodFilter {
        match self {
            Self::Get => MethodFilter::GET,
            Self::Post => MethodFilter::POST,
            Self::Put => MethodFilter::PUT,
            Self::Patch => MethodFilter::PATCH,
            Self::Delete => MethodFilter::DELETE,
        }
    }
    pub fn read_only(self) -> bool {
        self == Self::Get
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "permission", rename_all = "snake_case")]
pub enum Access {
    Public,
    Authenticated,
    Permission(String),
}

#[derive(Clone, Debug, Serialize)]
pub struct Smoke {
    pub path: String,
    pub body: Option<Value>,
}

impl Smoke {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            body: None,
        }
    }
    pub fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Endpoint {
    pub method: HttpMethod,
    pub path: String,
    pub access: Access,
    pub success: u16,
    pub policy: Option<String>,
    pub contract: crate::Contract,
    // Test bodies may contain sensitive data; never expose them via route inventory.
    #[serde(skip_serializing)]
    pub smoke: Option<Smoke>,
}

impl Endpoint {
    /// HTTP GET is eligible for read-only tooling only when it does not declare
    /// a protocol state transition such as browser login or a callback.
    pub fn read_only(&self) -> bool {
        self.method.read_only() && !self.contract.protocol_transition
    }

    pub fn new(method: HttpMethod, path: impl Into<String>, access: Access, success: u16) -> Self {
        Self {
            method,
            path: path.into(),
            access,
            success,
            policy: None,
            contract: crate::Contract::default(),
            smoke: None,
        }
    }
    pub fn contract(mut self, contract: crate::Contract) -> Self {
        self.contract = contract;
        self
    }
    /// Transform the existing contract without repeating its operation,
    /// response, version or error declarations. The same registration-time
    /// validation applies to the returned contract; access and policy are
    /// unchanged. `contract` remains available for deliberate replacement.
    pub fn map_contract(
        mut self,
        configure: impl FnOnce(crate::Contract) -> crate::Contract,
    ) -> Self {
        self.contract = configure(self.contract);
        self
    }
    pub fn policy(mut self, name: impl Into<String>) -> Self {
        self.policy = Some(name.into());
        self
    }
    pub fn smoke(mut self, fixture: Smoke) -> Self {
        self.smoke = Some(fixture);
        self
    }
}

/// Restrict v0.1 managed routes to static segments and named captures.
/// Axum catch-all/custom routing is a future, explicit escape hatch.
pub(crate) fn route_shape(path: &str) -> Option<std::borrow::Cow<'_, str>> {
    if path == "/" {
        return Some(path.into());
    }
    if !path.starts_with('/') || path.ends_with('/') {
        return None;
    }
    // A static path is already its own shape. Only captures require rewriting.
    let mut shape = path
        .contains('{')
        .then(|| String::with_capacity(path.len()));
    let mut captures = std::collections::HashSet::new();
    for segment in path[1..].split('/') {
        if let Some(shape) = &mut shape {
            shape.push('/');
        }
        if let Some(name) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            if name.is_empty()
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !captures.insert(name)
            {
                return None;
            }
            shape.as_mut()?.push_str("{}");
        } else {
            if segment.is_empty()
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'~'))
                || matches!(segment, "." | "..")
            {
                return None;
            }
            if let Some(shape) = &mut shape {
                shape.push_str(segment);
            }
        }
    }
    Some(shape.map_or(std::borrow::Cow::Borrowed(path), std::borrow::Cow::Owned))
}

/// Of everything below a path without captures, `/app/{*file}`.
#[cfg(feature = "files")]
pub(crate) fn folder_shape(path: &str) -> Option<std::borrow::Cow<'_, str>> {
    let mount = path.strip_suffix("/{*file}")?;
    let plain = mount.is_empty() || (!mount.contains('{') && route_shape(mount).is_some());
    plain.then_some(path.into())
}

pub fn origin_uri(value: &str) -> Option<Uri> {
    if !value.starts_with('/') || value.starts_with("//") || value.contains('#') {
        return None;
    }
    let uri: Uri = value.parse().ok()?;
    if uri.scheme().is_some() || uri.authority().is_some() {
        return None;
    }
    Some(uri)
}

pub fn matches_path(pattern: &str, concrete: &str) -> bool {
    let Some(uri) = origin_uri(concrete) else {
        return false;
    };
    let mut pattern = pattern.split('/');
    let mut actual = uri.path().split('/');
    loop {
        match (pattern.next(), actual.next()) {
            (None, None) => return true,
            // Everything below: the last segment of the route of a folder.
            (Some(p), Some(_)) if p.starts_with("{*") => return true,
            (Some(p), Some(a))
                if p == a || (p.starts_with('{') && p.ends_with('}') && !a.is_empty()) => {}
            _ => return false,
        }
    }
}

/// Static segments outrank capture segments at the first differing position, and
/// both what is below a folder. Only compare routes that match the same concrete
/// URI.
#[doc(hidden)]
pub fn route_priority(pattern: &str) -> Vec<u8> {
    let rank = |segment: &str| match segment {
        below if below.starts_with("{*") => 0,
        capture if capture.starts_with('{') => 1,
        _ => 2,
    };
    pattern.split('/').map(rank).collect()
}
