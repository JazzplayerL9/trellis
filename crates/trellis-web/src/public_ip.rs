//! Whether an IP address is on the public internet.
//!
//! A name anyone registered can point anywhere: at this computer, the router, a printer. So the
//! address it leads to is checked before connecting, and the connection is made to exactly the
//! address that was checked.
//!
//! # Research
//! - **IANA IPv4 and IPv6 Special-Purpose Address Registries** (RFC 6890 and its updates): the
//!   blocks below. The standard library's `is_global` is unstable.
//! - **RFC 6052, 3056, 4380, 4291**: ways to write an IPv4 address inside an IPv6 one, by which
//!   a gateway could lead back to a private address. They are all refused.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// IPv4 blocks that are not the public internet, with their prefix lengths.
const V4: [([u8; 4], u32); 16] = [
    ([0, 0, 0, 0], 8),
    ([10, 0, 0, 0], 8),
    ([100, 64, 0, 0], 10),
    ([127, 0, 0, 0], 8),
    ([169, 254, 0, 0], 16),
    ([172, 16, 0, 0], 12),
    ([192, 0, 0, 0], 24),
    ([192, 0, 2, 0], 24),
    ([192, 31, 196, 0], 24),
    ([192, 88, 99, 0], 24),
    ([192, 168, 0, 0], 16),
    ([198, 18, 0, 0], 15),
    ([198, 51, 100, 0], 24),
    ([203, 0, 113, 0], 24),
    // Multicast, and everything reserved up to broadcast.
    ([224, 0, 0, 0], 4),
    ([240, 0, 0, 0], 4),
];

/// Blocks within `2000::/3`, the only part of IPv6 in public use, that are not.
const V6: [([u16; 3], u32); 5] = [
    // Protocol assignments, Teredo and ORCHID among them.
    ([0x2001, 0, 0], 23),
    ([0x2001, 0xdb8, 0], 32),
    // 6to4, which holds an IPv4 address.
    ([0x2002, 0, 0], 16),
    // Documentation, again.
    ([0x3fff, 0, 0], 20),
    // AS112.
    ([0x2620, 0x4f, 0x8000], 48),
];

/// Whether `ip` is a public address.
#[must_use]
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let bits = ip.to_bits();
            !V4.iter().any(|(block, length)| {
                let shift = 32 - length;
                Ipv4Addr::from(*block).to_bits() >> shift == bits >> shift
            })
        }
        IpAddr::V6(ip) => {
            let bits = ip.to_bits();
            bits >> 125 == 1
                && !V6.iter().any(|([a, b, c], length)| {
                    let shift = 128 - length;
                    Ipv6Addr::new(*a, *b, *c, 0, 0, 0, 0, 0).to_bits() >> shift == bits >> shift
                })
        }
    }
}

/// The address to connect to out of all that a name leads to, or `None` if there is none or even
/// one of them is not public: a name with both is trying something. IPv4 is preferred.
#[must_use]
pub fn choose(all: &[IpAddr]) -> Option<IpAddr> {
    if !all.iter().all(|ip| is_public(*ip)) {
        return None;
    }
    all.iter()
        .find(|ip| ip.is_ipv4())
        .or_else(|| all.first())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_special_addresses_are_not_public() -> Result<(), std::net::AddrParseError> {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "203.0.113.9",
            "224.0.0.251",
            "239.255.255.250",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:192.168.1.1",
            "::ffff:8.8.8.8",
            "64:ff9b::c0a8:101",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::fb",
            "2001::1",
            "2001:db8::1",
            "2002:c0a8:101::1",
            "3fff::1",
            "4000::1",
        ] {
            assert!(!is_public(ip.parse()?), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.0.1",
            "198.20.0.1",
            "223.255.255.255",
            "2001:200::1",
            "2606:4700::1111",
            "2a00:1450:4001::1",
        ] {
            assert!(is_public(ip.parse()?), "{ip}");
        }
        Ok(())
    }

    #[test]
    fn one_private_address_spoils_the_name() -> Result<(), std::net::AddrParseError> {
        let (v4, v6, home) = (
            "8.8.8.8".parse()?,
            "2606:4700::1".parse()?,
            "192.168.1.1".parse()?,
        );
        assert_eq!(choose(&[v6, v4]), Some(v4));
        assert_eq!(choose(&[v6]), Some(v6));
        assert_eq!(choose(&[v4, home]), None);
        assert_eq!(choose(&[home]), None);
        assert_eq!(choose(&[]), None);
        Ok(())
    }
}
