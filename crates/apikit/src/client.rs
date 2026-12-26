//! Whose address a request comes from, and whose word for it is taken.
use crate::{core::ClientInfo, AppError};
use axum::{
    extract::{ConnectInfo, Request},
    http::{header, HeaderMap},
};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// The proxies whose `X-Forwarded-For` is believed; see
/// [`Api::client_info`](crate::Api::client_info).
///
/// A proxy named here has to append the address it sees to that header, or set
/// it. One that only passes on what its client sent lets everybody choose an
/// address.
#[derive(Clone, Debug)]
pub struct TrustedProxies(Vec<Network>);

#[derive(Clone, Copy, Debug)]
struct Network {
    address: IpAddr,
    prefix: u32,
}

/// The address as a number whose first bit is the first of the network.
fn bits(address: IpAddr) -> (u128, u32) {
    match address {
        IpAddr::V4(address) => (u128::from(address.to_bits()) << 96, 32),
        IpAddr::V6(address) => (address.to_bits(), 128),
    }
}

impl Network {
    fn parse(text: &str) -> Option<Self> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address.parse::<IpAddr>().ok()?, prefix.parse().ok()?),
            None => {
                let address = text.parse::<IpAddr>().ok()?;
                (address, bits(address).1)
            }
        };
        let canonical = address.to_canonical();
        let prefix = if canonical == address {
            prefix
        } else {
            u32::checked_sub(prefix, 96)?
        };
        let (number, length) = bits(canonical);
        // Everybody is no proxy, and `10.0.0.5/8` is more likely a mistake.
        let valid = (1..=length).contains(&prefix) && number << (prefix - 1) << 1 == 0;
        valid.then_some(Self {
            address: canonical,
            prefix,
        })
    }

    fn contains(&self, address: IpAddr) -> bool {
        self.address.is_ipv4() == address.is_ipv4()
            && (bits(self.address).0 ^ bits(address).0) >> (128 - self.prefix) == 0
    }
}

impl TrustedProxies {
    /// Clients connect directly, or nobody is believed.
    pub fn none() -> Self {
        Self(Vec::new())
    }

    /// Addresses and networks, `10.1.2.3`, `10.0.0.0/8`, `fd00::/8`.
    pub fn new<T: AsRef<str>>(networks: impl IntoIterator<Item = T>) -> Result<Self, AppError> {
        networks
            .into_iter()
            .map(|network| {
                let text = network.as_ref();
                Network::parse(text).ok_or_else(|| {
                    AppError::Invalid(format!("trusted proxy {text:?} is no address or network"))
                })
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    fn trusts(&self, address: IpAddr) -> bool {
        self.0.iter().any(|network| network.contains(address))
    }

    fn resolve(&self, peer: SocketAddr, headers: &HeaderMap) -> ClientInfo {
        let address = peer.ip().to_canonical();
        if self.trusts(address) {
            return ClientInfo::proxied(peer, self.forwarded(headers));
        }
        // A tunnel or proxy on this machine nobody named. What it says is not
        // believed, but its clients are not on this machine either.
        if address.is_loopback() && passed_on(headers) {
            return ClientInfo::proxied(peer, None);
        }
        ClientInfo::direct(peer)
    }

    /// The last address that is no proxy of ours. What stands before it is only
    /// what that client said, and is not even read.
    fn forwarded(&self, headers: &HeaderMap) -> Option<IpAddr> {
        for value in headers.get_all("x-forwarded-for").iter().rev() {
            for hop in value.as_bytes().rsplit(|byte| *byte == b',') {
                let address = hop_address(std::str::from_utf8(hop).ok()?.trim())?;
                if !self.trusts(address) {
                    return Some(address);
                }
            }
        }
        None
    }
}

/// Some proxies add the port.
fn hop_address(text: &str) -> Option<IpAddr> {
    let bare = text
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .unwrap_or(text);
    let address = bare
        .parse::<IpAddr>()
        .or_else(|_| text.parse::<SocketAddr>().map(|address| address.ip()));
    address.ok().map(|address| address.to_canonical())
}

/// Whether a proxy left a trace.
fn passed_on(headers: &HeaderMap) -> bool {
    headers.keys().any(|name| {
        let name = name.as_str();
        name.starts_with("x-forwarded-")
            || matches!(
                name,
                "forwarded"
                    | "via"
                    | "x-real-ip"
                    | "x-client-ip"
                    | "true-client-ip"
                    | "cf-connecting-ip"
            )
    })
}

/// Finds out who sent a request, for an application that asked for it.
pub(crate) struct Clients {
    proxies: TrustedProxies,
    warned: AtomicBool,
}

impl Clients {
    pub(crate) fn new(proxies: TrustedProxies) -> Self {
        Self {
            proxies,
            warned: AtomicBool::new(false),
        }
    }

    pub(crate) fn of(&self, request: &Request) -> Option<Arc<ClientInfo>> {
        let peer = request.extensions().get::<ConnectInfo<SocketAddr>>();
        let Some(ConnectInfo(peer)) = peer else {
            // An application that limits attempts by address must not find out
            // by being attacked.
            if !self.warned.swap(true, Ordering::Relaxed) {
                tracing::warn!("client_address_missing: requests come without ConnectInfo");
            }
            return None;
        };
        let headers = request.headers();
        let client = self.proxies.resolve(*peer, headers);
        let name = headers.get(header::USER_AGENT);
        Some(Arc::new(match name.and_then(|name| name.to_str().ok()) {
            Some(name) => client.with_user_agent(name),
            None => client,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ClientAddress;
    use axum::http::HeaderName;

    fn resolve(proxies: &[&str], peer: &str, headers: &[(&'static str, &str)]) -> ClientAddress {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(
                HeaderName::from_static(name),
                axum::http::HeaderValue::from_bytes(value.as_bytes()).unwrap(),
            );
        }
        let peer = SocketAddr::new(peer.parse().unwrap(), 4000);
        let client = TrustedProxies::new(proxies).unwrap().resolve(peer, &map);
        assert_eq!(client.peer().ip(), peer.ip().to_canonical());
        client.address()
    }

    fn direct(address: &str) -> ClientAddress {
        ClientAddress::Direct(address.parse().unwrap())
    }

    const FORWARDED: &str = "x-forwarded-for";

    #[test]
    fn a_stranger_cannot_change_who_it_is() {
        for name in [FORWARDED, "forwarded", "x-real-ip", "via"] {
            assert_eq!(
                resolve(&["10.0.0.0/8"], "192.0.2.7", &[(name, "127.0.0.1")]),
                direct("192.0.2.7")
            );
        }
    }

    #[test]
    fn only_what_trusted_proxies_added_counts() {
        for (peer, chain, expected) in [
            ("10.0.0.2", vec!["203.0.113.9"], Some("203.0.113.9")),
            // The client invented what stands before its address.
            (
                "10.0.0.2",
                vec!["127.0.0.1, 203.0.113.9"],
                Some("203.0.113.9"),
            ),
            (
                "10.0.0.2",
                vec!["127.0.0.1", "203.0.113.9, 10.3.0.1"],
                Some("203.0.113.9"),
            ),
            // Nor can it hide behind nonsense.
            (
                "10.0.0.2",
                vec!["\u{fc},,?", "\u{fc},203.0.113.9"],
                Some("203.0.113.9"),
            ),
            ("::1", vec!["[2001:db8::1]:443"], Some("2001:db8::1")),
            (
                "::ffff:10.0.0.2",
                vec!["203.0.113.9:80"],
                Some("203.0.113.9"),
            ),
            ("10.0.0.2", vec!["::ffff:203.0.113.9"], Some("203.0.113.9")),
            // Not known is not a guess.
            ("10.0.0.2", vec![], None),
            ("10.0.0.2", vec!["10.0.0.3"], None),
            ("10.0.0.2", vec!["203.0.113.9, unknown"], None),
            ("10.0.0.2", vec!["203.0.113.9,"], None),
            ("::1", vec![], None),
        ] {
            let headers: Vec<_> = chain.iter().map(|value| (FORWARDED, *value)).collect();
            let expected = expected.map_or(ClientAddress::Unknown, |address| {
                ClientAddress::Forwarded(address.parse().unwrap())
            });
            let address = resolve(&["10.0.0.0/8", "::1"], peer, &headers);
            assert_eq!(address, expected, "{peer} {chain:?}");
        }
    }

    #[test]
    fn a_tunnel_on_this_machine_does_not_look_like_a_program_here() {
        assert_eq!(resolve(&[], "127.0.0.1", &[]), direct("127.0.0.1"));
        assert_eq!(resolve(&[], "::1", &[("user-agent", "x")]), direct("::1"));
        for name in [FORWARDED, "x-forwarded-proto", "forwarded", "via"] {
            let address = resolve(&[], "127.0.0.1", &[(name, "127.0.0.1")]);
            assert_eq!(address, ClientAddress::Unknown, "{name}");
        }
        // One that leaves no trace has to be named.
        assert_eq!(
            resolve(&["127.0.0.1"], "127.0.0.1", &[]),
            ClientAddress::Unknown
        );
    }

    #[test]
    fn a_network_is_written_without_doubt() {
        for text in [
            "",
            "10.0.0.0/0",
            "::/0",
            "10.0.0.5/8",
            "10.0.0.0/33",
            "10.0.0.0/-1",
            "proxy.example",
            "10.0.0.1:80",
            "::ffff:0:0/90",
        ] {
            assert!(TrustedProxies::new([text]).is_err(), "{text}");
        }
        let trusts = |network, address: &str| {
            let proxies = TrustedProxies::new([network]).unwrap();
            proxies.trusts(address.parse().unwrap())
        };
        assert!(trusts("172.16.0.0/12", "172.31.255.255"));
        assert!(!trusts("172.16.0.0/12", "172.32.0.0"));
        assert!(trusts("::ffff:10.0.0.0/104", "10.9.9.9"));
        assert!(trusts("128.0.0.0/1", "255.0.0.1"));
        assert!(trusts("fd00::/8", "fdff::1") && !trusts("fd00::/8", "fe00::1"));
        assert!(!trusts("::1", "::2") && !trusts("::/1", "0.0.0.1"));
    }
}
