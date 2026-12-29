//! IP address classification for outbound network policy.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::{Ipv4Net, Ipv6Net};

const BLOCKED_V4: &[Ipv4Net] = &[
    // "This" network (RFC 1122)
    Ipv4Net::new_assert(Ipv4Addr::new(0, 0, 0, 0), 8),
    // Private-use (RFC 1918)
    Ipv4Net::new_assert(Ipv4Addr::new(10, 0, 0, 0), 8),
    // Shared address space / CGNAT (RFC 6598)
    Ipv4Net::new_assert(Ipv4Addr::new(100, 64, 0, 0), 10),
    // Loopback (RFC 1122)
    Ipv4Net::new_assert(Ipv4Addr::new(127, 0, 0, 0), 8),
    // Link-local / cloud IMDS (RFC 3927)
    Ipv4Net::new_assert(Ipv4Addr::new(169, 254, 0, 0), 16),
    // Private-use (RFC 1918)
    Ipv4Net::new_assert(Ipv4Addr::new(172, 16, 0, 0), 12),
    // IETF protocol assignments (RFC 6890)
    Ipv4Net::new_assert(Ipv4Addr::new(192, 0, 0, 0), 24),
    // TEST-NET-1 documentation (RFC 5737)
    Ipv4Net::new_assert(Ipv4Addr::new(192, 0, 2, 0), 24),
    // Deprecated 6to4 relay anycast (RFC 7526)
    Ipv4Net::new_assert(Ipv4Addr::new(192, 88, 99, 0), 24),
    // Private-use (RFC 1918)
    Ipv4Net::new_assert(Ipv4Addr::new(192, 168, 0, 0), 16),
    // Benchmarking (RFC 2544)
    Ipv4Net::new_assert(Ipv4Addr::new(198, 18, 0, 0), 15),
    // TEST-NET-2 documentation (RFC 5737)
    Ipv4Net::new_assert(Ipv4Addr::new(198, 51, 100, 0), 24),
    // TEST-NET-3 documentation (RFC 5737)
    Ipv4Net::new_assert(Ipv4Addr::new(203, 0, 113, 0), 24),
    // Multicast (RFC 5771)
    Ipv4Net::new_assert(Ipv4Addr::new(224, 0, 0, 0), 4),
    // Reserved for future use & broadcast 255.255.255.255 (RFC 1112)
    Ipv4Net::new_assert(Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// Global unicast IPv6 allocation (`2000::/3`, RFC 4291).
const GLOBAL_UNICAST_V6: Ipv6Net =
    Ipv6Net::new_assert(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);

/// Reserved/special ranges carved out of `2000::/3`.
const BLOCKED_GLOBAL_V6: &[Ipv6Net] = &[
    // Teredo (RFC 4380)
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32),
    // Benchmarking (RFC 5180)
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 2, 0, 0, 0, 0, 0, 0), 48),
    // Deprecated ORCHID (RFC 4843)
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0x0010, 0, 0, 0, 0, 0, 0), 28),
    // ORCHIDv2 (RFC 7343)
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0x0020, 0, 0, 0, 0, 0, 0), 28),
    // Documentation (RFC 3849)
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32),
    // 6to4 (RFC 3056)
    Ipv6Net::new_assert(Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    // Documentation (RFC 9637)
    Ipv6Net::new_assert(Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

/// Returns `true` only if `ip` is a publicly routable unicast address safe for outbound fetch.
#[must_use]
pub fn is_globally_routable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_globally_routable_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_globally_routable_v4(mapped);
            }
            GLOBAL_UNICAST_V6.contains(&v6)
                && !BLOCKED_GLOBAL_V6.iter().any(|net| net.contains(&v6))
        }
    }
}

fn is_globally_routable_v4(v4: Ipv4Addr) -> bool {
    !BLOCKED_V4.iter().any(|net| net.contains(&v4))
}
