//! The visitor's address. Read it with `Extension<ClientIp>`.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::HeaderMap,
    middleware::Next,
    response::Response,
};
use ipnet::IpNet;

use crate::state::AppState;

#[derive(Clone, Copy, Debug)]
pub struct ClientIp(pub IpAddr);

impl ClientIp {
    /// What limits count. One IPv6 visitor usually owns a whole /64.
    pub fn network(self) -> IpAddr {
        match self.0 {
            IpAddr::V4(_) => self.0,
            IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & (!0 << 64))),
        }
    }
}

pub async fn set(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let address = resolve(peer.ip(), request.headers(), &state.config.trusted_proxies);
    request.extensions_mut().insert(ClientIp(address));
    next.run(request).await
}

/// Believes `X-Forwarded-For` only from a trusted proxy. Each proxy appends the peer it saw, so
/// the visitor is the last address that is not one of our proxies.
fn resolve(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let is_trusted = |address: IpAddr| trusted.iter().any(|network| network.contains(&address));
    let mut client = peer.to_canonical();

    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .rev()
        .flat_map(|value| value.to_str().unwrap_or_default().rsplit(','));
    for entry in forwarded {
        if !is_trusted(client) {
            break;
        }
        let Ok(address) = entry.trim().parse::<IpAddr>() else {
            break;
        };
        client = address.to_canonical();
    }
    client
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(peer: &str, forwarded: &[&str]) -> String {
        let trusted = ["192.0.2.0/24".parse().unwrap()];
        let mut headers = HeaderMap::new();
        for value in forwarded {
            headers.append("x-forwarded-for", value.parse().unwrap());
        }
        resolve(peer.parse().unwrap(), &headers, &trusted).to_string()
    }

    #[test]
    fn ipv6_addresses_of_one_network_count_as_one_visitor() {
        let network = |address: &str| ClientIp(address.parse().unwrap()).network();

        assert_eq!(network("2001:db8:0:1::2"), network("2001:db8:0:1:ffff::3"));
        assert_ne!(network("2001:db8:0:1::2"), network("2001:db8:0:2::2"));
        assert_ne!(network("192.0.2.1"), network("192.0.2.2"));
    }

    #[test]
    fn headers_from_another_peer_are_ignored() {
        assert_eq!(client("198.51.100.7", &["203.0.113.1"]), "198.51.100.7");
    }

    #[test]
    fn a_trusted_proxy_names_the_visitor() {
        assert_eq!(client("192.0.2.1", &["203.0.113.1"]), "203.0.113.1");
        assert_eq!(client("::ffff:192.0.2.1", &["203.0.113.1"]), "203.0.113.1");
    }

    #[test]
    fn addresses_that_the_visitor_sent_are_ignored() {
        assert_eq!(
            client("192.0.2.1", &["203.0.113.9, 203.0.113.1"]),
            "203.0.113.1"
        );
        assert_eq!(
            client("192.0.2.1", &["203.0.113.9", "203.0.113.1"]),
            "203.0.113.1"
        );
    }

    #[test]
    fn a_chain_of_trusted_proxies_is_followed() {
        assert_eq!(
            client("192.0.2.1", &["203.0.113.1, 192.0.2.2"]),
            "203.0.113.1"
        );
    }

    #[test]
    fn without_a_readable_address_the_last_proxy_counts() {
        assert_eq!(client("192.0.2.1", &[]), "192.0.2.1");
        assert_eq!(client("192.0.2.1", &["203.0.113.1, junk"]), "192.0.2.1");
    }
}
