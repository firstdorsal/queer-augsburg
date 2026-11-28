//! Who a request comes from, for the rate limits. Behind traefik the TCP peer is traefik, so
//! the client is read from `X-Forwarded-For`, but only when the peer is one of
//! `auth.trustedProxies`: anybody else could write any address there.

use super::tokens::{hmac256, HmacPurpose};
use axum::http::HeaderMap;
use ipnet::IpNet;
use std::net::{IpAddr, Ipv6Addr};

/// The key a client is counted under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClientKey {
    /// An IPv4 address, or the /64 of an IPv6 address (one subscriber line or host gets a
    /// whole /64, so its single addresses mean nothing).
    Address(IpAddr),
    /// A trusted proxy that did not say who the client is: every such request shares one key,
    /// which is stricter, never looser.
    UnknownBehindProxy,
}

impl ClientKey {
    /// The IPv6 site of the client ([`IPV6_SITE_PREFIX_BITS`]), for the looser limit per site
    /// (`auth.limits.siteFactor`); `None` for IPv4 and for the shared proxy key.
    pub fn site(self) -> Option<ClientKey> {
        match self {
            ClientKey::Address(IpAddr::V6(v6)) => {
                let prefix = u128::from(v6) & !(u128::MAX >> IPV6_SITE_PREFIX_BITS);
                Some(ClientKey::Address(IpAddr::V6(Ipv6Addr::from(prefix))))
            }
            ClientKey::Address(IpAddr::V4(_)) | ClientKey::UnknownBehindProxy => None,
        }
    }

    /// Who asked for a mailed link, as `magic_link_tokens.requester` stores it: HMAC-SHA256 of
    /// the key under `key`, which lives only in the process (`AuthContext::requester`).
    ///
    /// An IPv6 client counts as its /48 here, not its /64: the per-address cap of twenty links an
    /// hour is shared by all requesters, so with a requester per /64 one /48 (65,536 /64s, free
    /// from tunnel brokers) could fill a member's cap alone and keep it full, and the member's own
    /// request would get no mail. Per /48 that takes at least four sites or IPv4 addresses (five
    /// links an hour each). Members in one /48 share a requester only for the same address, which
    /// is one person's.
    pub fn requester(self, key: &[u8; 32]) -> [u8; 32] {
        let client = match self.site().unwrap_or(self) {
            ClientKey::Address(address) => address.to_string(),
            ClientKey::UnknownBehindProxy => "unknown behind proxy".to_string(),
        };
        hmac256(key, HmacPurpose::Requester, &[client.as_bytes()])
    }
}

/// `peer` is the TCP peer. If it is not a trusted proxy, it is the client. Otherwise
/// `X-Forwarded-For` (all such headers, in order) is read from the right, skipping trusted
/// proxies; the first other address is the client. Entries left of it were written by the
/// client and are never read.
pub fn client_key(peer: IpAddr, headers: &HeaderMap, trusted_proxies: &[IpNet]) -> ClientKey {
    let peer = peer.to_canonical();
    if !is_trusted(peer, trusted_proxies) {
        return key_of(peer);
    }
    let mut forwarded = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        let Ok(value) = value.to_str() else {
            return ClientKey::UnknownBehindProxy;
        };
        forwarded.extend(value.split(',').map(str::trim));
    }
    for entry in forwarded.into_iter().rev() {
        let Ok(address) = entry.parse::<IpAddr>() else {
            return ClientKey::UnknownBehindProxy;
        };
        let address = address.to_canonical();
        if !is_trusted(address, trusted_proxies) {
            return key_of(address);
        }
    }
    ClientKey::UnknownBehindProxy
}

fn is_trusted(address: IpAddr, trusted_proxies: &[IpNet]) -> bool {
    trusted_proxies.iter().any(|net| net.contains(&address))
}

/// How much of an IPv6 address is a client: one network, a home or a phone.
pub const IPV6_CLIENT_PREFIX_BITS: u32 = 64;
/// How much of an IPv6 address is a site, the networks of one customer of a provider.
pub const IPV6_SITE_PREFIX_BITS: u32 = 48;

fn key_of(address: IpAddr) -> ClientKey {
    match address {
        IpAddr::V4(_) => ClientKey::Address(address),
        IpAddr::V6(v6) => {
            let prefix = u128::from(v6) & !(u128::MAX >> IPV6_CLIENT_PREFIX_BITS);
            ClientKey::Address(IpAddr::V6(Ipv6Addr::from(prefix)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append("x-forwarded-for", HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    fn proxies() -> Vec<IpNet> {
        vec![
            "192.168.160.27/32".parse().unwrap(),
            "fd4d:6169:6c63:6f78::/64".parse().unwrap(),
        ]
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn address(text: &str) -> ClientKey {
        ClientKey::Address(ip(text))
    }

    #[test]
    fn an_untrusted_peer_is_the_client_whatever_it_writes() {
        let key = client_key(ip("203.0.113.9"), &headers(&["198.51.100.1"]), &proxies());
        assert_eq!(key, address("203.0.113.9"));
        let key = client_key(ip("203.0.113.9"), &headers(&[]), &[]);
        assert_eq!(key, address("203.0.113.9"));
    }

    #[test]
    fn behind_a_trusted_proxy_the_rightmost_other_address_counts() {
        let spoofed = headers(&["1.1.1.1, 2.2.2.2", "198.51.100.7"]);
        let key = client_key(ip("192.168.160.27"), &spoofed, &proxies());
        assert_eq!(key, address("198.51.100.7"));
    }

    #[test]
    fn trusted_hops_are_skipped() {
        let chain = headers(&["1.1.1.1, 198.51.100.7, 192.168.160.27"]);
        let key = client_key(ip("192.168.160.27"), &chain, &proxies());
        assert_eq!(key, address("198.51.100.7"));
    }

    #[test]
    fn a_trusted_proxy_without_a_usable_header_is_one_shared_key() {
        let proxy = ip("192.168.160.27");
        for value in [
            vec![],
            vec!["192.168.160.27"],
            vec!["not an address"],
            vec![""],
        ] {
            let key = client_key(proxy, &headers(&value), &proxies());
            assert_eq!(key, ClientKey::UnknownBehindProxy, "{value:?}");
        }
        // An unparsable entry right of the client stops the walk: it is not skipped.
        let key = client_key(proxy, &headers(&["198.51.100.7, garbage"]), &proxies());
        assert_eq!(key, ClientKey::UnknownBehindProxy);
    }

    #[test]
    fn ipv4_mapped_addresses_are_ipv4() {
        // A dual-stack listener on [::] sees IPv4 peers as ::ffff:a.b.c.d.
        let key = client_key(
            ip("::ffff:192.168.160.27"),
            &headers(&["::ffff:198.51.100.7"]),
            &proxies(),
        );
        assert_eq!(key, address("198.51.100.7"));
        let key = client_key(ip("::ffff:203.0.113.9"), &headers(&[]), &proxies());
        assert_eq!(key, address("203.0.113.9"));
    }

    #[test]
    fn a_site_is_the_48_of_an_ipv6_client() {
        let key = client_key(ip("2001:db8:1:2:aaaa::1"), &headers(&[]), &[]);
        assert_eq!(key.site(), Some(address("2001:db8:1::")));
        let other_64 = client_key(ip("2001:db8:1:ffff::1"), &headers(&[]), &[]);
        assert_eq!(other_64.site(), key.site());
        let other_48 = client_key(ip("2001:db8:2::1"), &headers(&[]), &[]);
        assert_ne!(other_48.site(), key.site());
        assert_eq!(address("198.51.100.7").site(), None);
        assert_eq!(ClientKey::UnknownBehindProxy.site(), None);
    }

    #[test]
    fn the_requester_is_keyed_and_tells_clients_apart() {
        let key = [3u8; 32];
        let a = address("198.51.100.7");
        assert_eq!(a.requester(&key), a.requester(&key));
        assert_ne!(a.requester(&key), address("198.51.100.8").requester(&key));
        assert_ne!(a.requester(&key), a.requester(&[4u8; 32]));
        assert_ne!(
            a.requester(&key),
            ClientKey::UnknownBehindProxy.requester(&key)
        );
        // Hashed under its own purpose: never a decoy's value under the same key.
        assert_eq!(
            a.requester(&key),
            hmac256(&key, HmacPurpose::Requester, &[b"198.51.100.7"])
        );
        assert_ne!(
            a.requester(&key),
            hmac256(&key, HmacPurpose::DecoyId, &[b"198.51.100.7"])
        );
    }

    #[test]
    fn an_ipv6_requester_is_its_48() {
        let key = [3u8; 32];
        let one_site = |text: &str| client_key(ip(text), &headers(&[]), &[]).requester(&key);
        // Every /64 of one /48 is one requester…
        assert_eq!(one_site("2001:db8:7:1::1"), one_site("2001:db8:7:ffff::2"));
        assert_eq!(one_site("2001:db8:7:1::1"), one_site("2001:db8:7::"));
        // …another /48 is another, and IPv4 stays per address.
        assert_ne!(one_site("2001:db8:7:1::1"), one_site("2001:db8:8:1::1"));
        assert_ne!(one_site("198.51.100.7"), one_site("198.51.100.8"));
    }

    #[test]
    fn ipv6_clients_are_counted_per_64() {
        let a = client_key(ip("2001:db8:1:2:aaaa::1"), &headers(&[]), &[]);
        let b = client_key(ip("2001:db8:1:2:bbbb::2"), &headers(&[]), &[]);
        let c = client_key(ip("2001:db8:1:3::1"), &headers(&[]), &[]);
        assert_eq!(a, address("2001:db8:1:2::"));
        assert_eq!(a, b);
        assert_ne!(a, c);
        let behind = client_key(
            ip("fd4d:6169:6c63:6f78::1b"),
            &headers(&["2001:db8:1:2:cccc::3"]),
            &proxies(),
        );
        assert_eq!(behind, a);
    }
}
