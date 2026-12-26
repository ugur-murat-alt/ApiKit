//! For which names this server answers.
use crate::{ApiError, ApiResult, AppError};
use axum::{
    body::Body,
    http::{header, Request, StatusCode, Version},
    response::Response,
    routing::future::RouteFuture,
    Router,
};
use std::{
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
    task::{Context, Poll},
};
use tower::Service;

/// The names a server answers for; see
/// [`Api::allowed_hosts`](crate::Api::allowed_hosts).
#[derive(Clone, Debug)]
pub struct AllowedHosts {
    entries: Vec<Entry>,
    addresses: bool,
}

#[derive(Clone, Debug)]
struct Entry {
    name: Allowed,
    port: Option<u16>,
}

#[derive(Clone, Debug)]
enum Allowed {
    Address(IpAddr),
    Name(String),
    /// Every name that ends with this one and its dot.
    Below(String),
}

/// What a request says it wants to reach.
#[derive(Clone, Copy)]
struct Host<'a> {
    name: Name<'a>,
    port: Option<u16>,
}

#[derive(Clone, Copy)]
enum Name<'a> {
    Address(IpAddr),
    Text(&'a str),
}

impl PartialEq for Host<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port
            && match (self.name, other.name) {
                (Name::Address(one), Name::Address(other)) => one == other,
                (Name::Text(one), Name::Text(other)) => one.eq_ignore_ascii_case(other),
                _ => false,
            }
    }
}

impl<'a> Host<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let (name, port) = if let Some(rest) = text.strip_prefix('[') {
            let (address, port) = rest.split_once(']')?;
            let address = address.parse::<Ipv6Addr>().ok()?;
            (Name::Address(address.into()), port)
        } else {
            let (name, port) = text.split_at(text.find(':').unwrap_or(text.len()));
            let name = match name.parse::<Ipv4Addr>() {
                Ok(address) => Name::Address(address.into()),
                Err(_) if is_name(name) => Name::Text(name),
                Err(_) => return None,
            };
            (name, port)
        };
        let port = match port.strip_prefix(':') {
            // `parse` alone takes a sign.
            Some(port) if port.bytes().all(|byte| byte.is_ascii_digit()) => {
                Some(port.parse().ok()?)
            }
            None if port.is_empty() => None,
            _ => return None,
        };
        Some(Self { name, port })
    }

    /// One, without doubt. HTTP/2 names it in the request target and may repeat
    /// it, HTTP/1.1 needs the header in any case (RFC 9112, 3.2).
    fn of<B>(request: &'a Request<B>) -> Option<Self> {
        let mut headers = request.headers().get_all(header::HOST).iter();
        let header = headers.next();
        if headers.next().is_some() {
            return None;
        }
        let target = request.uri().authority();
        let target = target.map(|authority| Host::parse(authority.as_str()));
        let Some(header) = header else {
            return target.filter(|_| request.version() >= Version::HTTP_2)?;
        };
        let header = Host::parse(header.to_str().ok()?)?;
        match target {
            Some(target) if target != Some(header) => None,
            _ => Some(header),
        }
    }
}

/// A name of DNS, or one people give machines, with `_`.
fn is_name(text: &str) -> bool {
    (1..=253).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

impl Entry {
    fn parse(text: &str) -> Option<Self> {
        if let Ok(address) = text.parse::<Ipv6Addr>() {
            return Some(Self {
                name: Allowed::Address(address.into()),
                port: None,
            });
        }
        let (text, below) = match text.strip_prefix("*.") {
            Some(text) => (text, true),
            None => (text, false),
        };
        let host = Host::parse(text)?;
        let name = match host.name {
            Name::Text(name) if below => Allowed::Below(name.to_ascii_lowercase()),
            Name::Text(name) => Allowed::Name(name.to_ascii_lowercase()),
            Name::Address(address) if !below => Allowed::Address(address),
            Name::Address(_) => return None,
        };
        Some(Self {
            name,
            port: host.port,
        })
    }

    fn allows(&self, host: Host<'_>) -> bool {
        let named = match (&self.name, host.name) {
            (Allowed::Address(allowed), Name::Address(address)) => *allowed == address,
            (Allowed::Name(allowed), Name::Text(name)) => allowed.eq_ignore_ascii_case(name),
            (Allowed::Below(parent), Name::Text(name)) => {
                let (name, parent) = (name.as_bytes(), parent.as_bytes());
                name.len() > parent.len() + 1 && {
                    let (below, end) = name.split_at(name.len() - parent.len());
                    below.ends_with(b".") && end.eq_ignore_ascii_case(parent)
                }
            }
            _ => false,
        };
        named && (self.port.is_none() || self.port == host.port)
    }
}

impl AllowedHosts {
    /// Names and addresses, `chat.example`, `localhost`, `192.168.1.5`, `::1`.
    ///
    /// `*.shop.example` is every name below `shop.example`, not that name
    /// itself. With a port, `localhost:8080`, the request has to name this port;
    /// without one it may name any or none. A client leaves out the usual port of
    /// its scheme.
    pub fn new<T: AsRef<str>>(hosts: impl IntoIterator<Item = T>) -> Result<Self, AppError> {
        let entries = hosts.into_iter().map(|host| {
            let text = host.as_ref();
            Entry::parse(text).ok_or_else(|| {
                AppError::Invalid(format!("allowed host {text:?} is no name or address"))
            })
        });
        Ok(Self {
            entries: entries.collect::<Result<_, _>>()?,
            addresses: false,
        })
    }

    /// Also every address written as such, `http://192.168.1.5:8080`, for a
    /// server in a network where its own changes. A page that was led here by a
    /// changed DNS answer always names the domain it came from, never an address.
    pub fn with_addresses(mut self) -> Self {
        self.addresses = true;
        self
    }

    /// A value for the `Host` header this list accepts, for tests and probes.
    pub fn example(&self) -> String {
        let Some(first) = self.entries.first() else {
            return "127.0.0.1".into();
        };
        let mut host = match &first.name {
            Allowed::Address(IpAddr::V6(address)) => format!("[{address}]"),
            Allowed::Address(address) => address.to_string(),
            Allowed::Name(name) => name.clone(),
            Allowed::Below(parent) => format!("www.{parent}"),
        };
        if let Some(port) = first.port {
            host.push_str(&format!(":{port}"));
        }
        host
    }

    pub(crate) fn validate(&self) -> Result<(), AppError> {
        if self.entries.is_empty() && !self.addresses {
            return Err(AppError::Invalid(
                "the list of allowed hosts is empty: every request would be refused".into(),
            ));
        }
        Ok(())
    }

    /// Whether a request may go on, for routes a program serves beside those of
    /// the application, which [`Api::allowed_hosts`](crate::Api::allowed_hosts)
    /// does not know.
    pub fn check<B>(&self, request: &Request<B>) -> ApiResult<()> {
        self.admit(request).map_err(Refusal::error)
    }

    fn admit<B>(&self, request: &Request<B>) -> Result<(), Refusal> {
        let host = Host::of(request).ok_or(Refusal::Invalid)?;
        let address = self.addresses && matches!(host.name, Name::Address(_));
        if address || self.entries.iter().any(|entry| entry.allows(host)) {
            Ok(())
        } else {
            Err(Refusal::NotAllowed)
        }
    }
}

/// Why a request was not let in. What it named is not repeated anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Invalid,
    NotAllowed,
}

impl Refusal {
    pub(crate) fn error(self) -> ApiError {
        match self {
            Self::Invalid => ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_host",
                "The request must name exactly one valid host.",
            ),
            Self::NotAllowed => ApiError::new(
                StatusCode::MISDIRECTED_REQUEST,
                "host_not_allowed",
                "This server does not answer for the requested host.",
            ),
        }
    }
}

/// Stands before everything else of the application, its CORS answers included.
#[derive(Clone)]
pub(crate) struct Gate<S> {
    pub next: S,
    pub hosts: Arc<AllowedHosts>,
    /// Answers what is not let in, as any other request without a route.
    pub refused: Router,
}

impl<S> Service<Request<Body>> for Gate<S>
where
    S: Service<
        Request<Body>,
        Response = Response,
        Error = Infallible,
        Future = RouteFuture<Infallible>,
    >,
{
    type Response = Response;
    type Error = Infallible;
    type Future = RouteFuture<Infallible>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.next.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<Body>) -> Self::Future {
        match self.hosts.admit(&request) {
            Ok(()) => self.next.call(request),
            Err(refusal) => {
                request.extensions_mut().insert(refusal);
                self.refused.call(request)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(version: Version, target: &str, hosts: &[&[u8]]) -> Request<Body> {
        let mut request = Request::builder().version(version).uri(target);
        for host in hosts {
            request = request.header(header::HOST, *host);
        }
        request.body(Body::empty()).unwrap()
    }

    fn admit(hosts: &AllowedHosts, host: &str) -> Result<(), Refusal> {
        hosts.admit(&request(Version::HTTP_11, "/", &[host.as_bytes()]))
    }

    #[test]
    fn only_listed_names_pass() {
        let hosts = AllowedHosts::new([
            "Chat.example",
            "localhost:8080",
            "127.0.0.1",
            "::1",
            "[fd00::5]:9000",
            "*.shop.example",
            "my_service",
        ])
        .unwrap();
        for host in [
            "chat.example",
            "CHAT.EXAMPLE:8443",
            "localhost:8080",
            "LocalHost:8080",
            "127.0.0.1",
            "127.0.0.1:1",
            "[::1]",
            "[0:0:0::1]:80",
            "[fd00::5]:9000",
            "ada.shop.example",
            "a.b.SHOP.example:443",
            "my_service:80",
        ] {
            assert_eq!(admit(&hosts, host), Ok(()), "{host}");
        }
        for host in [
            "evil.example",
            "chat.example.evil.test",
            "evil-chat.example",
            "chat.example.",
            "localhost",
            "localhost:80",
            "127.0.0.2",
            "2130706433",
            "[::2]",
            "[fd00::5]",
            "shop.example",
            ".shop.example",
            "evilshop.example",
            "ada.shop.example.evil.test",
        ] {
            assert_eq!(admit(&hosts, host), Err(Refusal::NotAllowed), "{host}");
        }
    }

    #[test]
    fn a_host_is_named_once_and_clearly() {
        let hosts = AllowedHosts::new(["localhost", "::1"]).unwrap();
        for host in [
            "",
            " ",
            "localhost:",
            "localhost:+80",
            "localhost:65536",
            "localhost:80:80",
            "localhost:80, evil.example",
            "localhost/",
            "localhost evil.example",
            "me@localhost",
            "http://localhost",
            "local%68ost",
            "::1",
            "[::1",
            "[::1]80",
            "[localhost]",
            "[::1%25eth0]",
        ] {
            assert_eq!(admit(&hosts, host), Err(Refusal::Invalid), "{host:?}");
        }
        let one = |target, sent: &[&[u8]]| hosts.admit(&request(Version::HTTP_11, target, sent));
        assert_eq!(one("/", &[]), Err(Refusal::Invalid));
        assert_eq!(
            one("/", &[b"localhost", b"localhost"]),
            Err(Refusal::Invalid)
        );
        assert_eq!(one("/", &[b"local\xffhost"]), Err(Refusal::Invalid));
        // The target may name it too, but not another one.
        assert_eq!(one("http://localhost/", &[b"LOCALHOST"]), Ok(()));
        assert_eq!(one("http://localhost/", &[]), Err(Refusal::Invalid));
        assert_eq!(
            one("http://localhost/", &[b"evil.example"]),
            Err(Refusal::Invalid)
        );
        assert_eq!(
            one("http://evil.example/", &[b"localhost"]),
            Err(Refusal::Invalid)
        );
    }

    #[test]
    fn http_2_names_it_in_the_target() {
        let hosts = AllowedHosts::new(["localhost"]).unwrap();
        let two = |target, sent: &[&[u8]]| hosts.admit(&request(Version::HTTP_2, target, sent));
        assert_eq!(two("http://localhost:80/", &[]), Ok(()));
        assert_eq!(two("http://localhost/", &[b"localhost"]), Ok(()));
        assert_eq!(two("/", &[b"localhost"]), Ok(()));
        assert_eq!(two("http://evil.example/", &[]), Err(Refusal::NotAllowed));
        assert_eq!(
            two("http://localhost/", &[b"evil.example"]),
            Err(Refusal::Invalid)
        );
        assert_eq!(two("http://me@localhost/", &[]), Err(Refusal::Invalid));
        assert_eq!(two("/", &[]), Err(Refusal::Invalid));
    }

    #[test]
    fn addresses_can_be_let_in_without_naming_them() {
        let hosts = AllowedHosts::new(["localhost"]).unwrap().with_addresses();
        for host in ["localhost", "10.1.2.3:8080", "[fe80::1]:8080"] {
            assert_eq!(admit(&hosts, host), Ok(()), "{host}");
        }
        for host in ["evil.example", "10.1.2.3.evil.example", "10.1.2", "0x7f.1"] {
            assert_eq!(admit(&hosts, host), Err(Refusal::NotAllowed), "{host}");
        }
    }

    #[test]
    fn routes_beside_the_application_can_ask_too() {
        let hosts = AllowedHosts::new(["localhost"]).unwrap();
        let check = |host: &[u8]| {
            let request = request(Version::HTTP_11, "/", &[host]).map(|_| ());
            hosts.check(&request).map_err(|error| error.status())
        };
        assert_eq!(check(b"localhost"), Ok(()));
        assert_eq!(check(b"evil.example"), Err(StatusCode::MISDIRECTED_REQUEST));
        assert_eq!(check(b"/"), Err(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn a_list_is_written_without_doubt() {
        for text in [
            "",
            "*",
            "*.",
            "*.10.0.0.1",
            "a.*.example",
            "https://chat.example",
            "chat.example/",
            "chat.example:https",
            "\u{fc}ber.example",
        ] {
            assert!(AllowedHosts::new([text]).is_err(), "{text}");
        }
        let nobody = AllowedHosts::new(std::iter::empty::<&str>()).unwrap();
        assert!(nobody.validate().is_err());
        assert!(nobody.with_addresses().validate().is_ok());
    }

    #[test]
    fn the_example_is_let_in() {
        for text in [
            "chat.example",
            "localhost:8080",
            "::1",
            "[::1]:80",
            "10.0.0.1",
            "*.shop.example:99",
        ] {
            let hosts = AllowedHosts::new([text]).unwrap();
            assert_eq!(admit(&hosts, &hosts.example()), Ok(()), "{text}");
        }
        let hosts = AllowedHosts::new(std::iter::empty::<&str>()).unwrap();
        let hosts = hosts.with_addresses();
        assert_eq!(admit(&hosts, &hosts.example()), Ok(()));
    }
}
