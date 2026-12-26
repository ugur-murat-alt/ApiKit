//! Where a request came from, as far as the network tells.
use std::{
    fmt,
    net::{IpAddr, Ipv6Addr, SocketAddr},
};

const MAX_USER_AGENT_BYTES: usize = 512;

/// The address of whoever sent a request.
///
/// It is no identity and no permission: addresses are shared and change. Use it
/// to limit attempts, to show a user their devices and to write a log. As the key
/// of a map it keeps everybody whose address is not known together and apart from
/// all others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ClientAddress {
    /// The other end of the socket, with no sign of a proxy.
    ///
    /// A loopback address means a program on this machine. That can be a tunnel
    /// or proxy that leaves no trace, as nginx does unless it is told otherwise,
    /// with the whole internet behind it. Name the loopback address as a trusted
    /// proxy where one runs, and never grant anything for it.
    Direct(IpAddr),
    /// Told by a proxy the application trusts.
    Forwarded(IpAddr),
    /// A proxy passed it on, and nobody who is trusted said for whom.
    Unknown,
}

impl ClientAddress {
    pub fn ip(self) -> Option<IpAddr> {
        match self {
            Self::Direct(address) | Self::Forwarded(address) => Some(address),
            Self::Unknown => None,
        }
    }

    /// The same for limiting attempts: of IPv6 only the first 64 bits count,
    /// because one customer has all addresses below them.
    pub fn network(self) -> Self {
        let network = |address| match address {
            IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(
                address.to_bits() & !u128::from(u64::MAX),
            )),
            address => address,
        };
        match self {
            Self::Direct(address) => Self::Direct(network(address)),
            Self::Forwarded(address) => Self::Forwarded(network(address)),
            Self::Unknown => Self::Unknown,
        }
    }
}

impl fmt::Display for ClientAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ip() {
            Some(address) => address.fmt(formatter),
            None => formatter.pad("unknown"),
        }
    }
}

/// The other end of a request or connection. The socket's peer and the client's
/// address are kept apart; they are the same unless a proxy is in between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientInfo {
    peer: SocketAddr,
    address: ClientAddress,
    user_agent: Option<Box<str>>,
}

impl ClientInfo {
    /// The peer is the client.
    pub fn direct(peer: SocketAddr) -> Self {
        let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
        Self {
            peer,
            address: ClientAddress::Direct(peer.ip()),
            user_agent: None,
        }
    }

    /// The peer passes on what `address` sent; `None` when that is not known or
    /// not to be believed.
    pub fn proxied(peer: SocketAddr, address: Option<IpAddr>) -> Self {
        Self {
            address: address.map_or(ClientAddress::Unknown, |address| {
                ClientAddress::Forwarded(address.to_canonical())
            }),
            ..Self::direct(peer)
        }
    }

    /// The name the program gives itself. At most 512 bytes are kept.
    pub fn with_user_agent(mut self, name: &str) -> Self {
        let end = name.floor_char_boundary(MAX_USER_AGENT_BYTES);
        self.user_agent = Some(name[..end].into());
        self
    }

    /// The other end of the socket: the client, or the proxy next to this server.
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    pub fn address(&self) -> ClientAddress {
        self.address
    }

    /// Text of the client's choice, to show, never to decide by.
    pub fn user_agent(&self) -> Option<&str> {
        self.user_agent.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_has_one_form() {
        let mapped = ClientInfo::direct("[::ffff:127.0.0.1]:9".parse().unwrap());
        assert_eq!(mapped, ClientInfo::direct("127.0.0.1:9".parse().unwrap()));
        let home = |text: &str| {
            let peer = "10.0.0.1:1".parse().unwrap();
            ClientInfo::proxied(peer, Some(text.parse().unwrap()))
                .address()
                .network()
        };
        assert_eq!(home("2001:db8:1:2:3::4"), home("2001:db8:1:2:ffff::"));
        assert_ne!(home("2001:db8:1:2::1"), home("2001:db8:1:3::1"));
        assert_ne!(home("192.0.2.1"), home("192.0.2.2"));
        assert_eq!(home("::ffff:192.0.2.1"), home("192.0.2.1"));
    }

    #[test]
    fn a_name_is_cut_between_characters() {
        let peer = "127.0.0.1:1".parse().unwrap();
        let client = ClientInfo::direct(peer).with_user_agent(&"ş".repeat(400));
        assert_eq!(client.user_agent().unwrap().len(), 512);
        let client = client.with_user_agent(&format!("a{}", "ş".repeat(400)));
        assert_eq!(client.user_agent().unwrap().len(), 511);
    }
}
