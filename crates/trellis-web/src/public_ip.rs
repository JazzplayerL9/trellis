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

/// How much of an IPv6 address stands for one customer of a provider, in bits. A home usually has
/// this much or less, and more than one network in it, so all of it counts as the home.
const HOME_V6_BITS: u32 = 56;

/// Shortest prefix of an IPv4 route that is taken for a network this computer is in. A shorter
/// one is half the internet, sent through a tunnel.
const SHORTEST_V4: u32 = 16;

/// The networks this computer is in, by their public addresses. With IPv6 every device at home
/// can have one, and it looks like any other on the internet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnNetworks {
    v4: Vec<(u32, u32)>,
    v6: Vec<u128>,
}

impl OwnNetworks {
    /// As the kernel lists them now. Without a list there is no such network: the file is missing
    /// when the protocol is turned off.
    #[must_use]
    pub fn read() -> Self {
        let text = |path| std::fs::read_to_string(path).unwrap_or_default();
        Self::parse(&text("/proc/net/if_inet6"), &text("/proc/net/route"))
    }

    /// From the text of `/proc/net/if_inet6` and `/proc/net/route`.
    #[must_use]
    pub fn parse(if_inet6: &str, route: &str) -> Self {
        let v6 = if_inet6
            .lines()
            .filter_map(|line| u128::from_str_radix(line.split_whitespace().next()?, 16).ok())
            .filter(|bits| is_public(Ipv6Addr::from_bits(*bits).into()))
            .map(|bits| bits >> (128 - HOME_V6_BITS))
            .collect();
        // Interface, destination, gateway, flags, three counters, mask; the numbers as the
        // bytes lie in memory.
        let v4 = route
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace().skip(1);
                let number = |field: &str| u32::from_str_radix(field, 16).ok().map(u32::from_be);
                let network = number(fields.next()?)?;
                let gateway = number(fields.next()?)?;
                let mask = number(fields.nth(4)?)?;
                (gateway == 0 && mask.leading_ones() >= SHORTEST_V4).then_some((network, mask))
            })
            .collect();
        Self { v4, v6 }
    }

    /// Whether `ip` is in one of them.
    #[must_use]
    pub fn contain(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(ip) => {
                let bits = ip.to_bits();
                self.v4.iter().any(|(net, mask)| bits & mask == net & mask)
            }
            IpAddr::V6(ip) => self.v6.contains(&(ip.to_bits() >> (128 - HOME_V6_BITS))),
        }
    }
}

/// The address to connect to out of all that a name leads to.
///
/// `None` if there is none, or if even one of them is not public or is in a network of this
/// computer (`own`): a name with both is trying something. IPv4 is preferred.
#[must_use]
pub fn choose(all: &[IpAddr], own: &OwnNetworks) -> Option<IpAddr> {
    if !all.iter().all(|ip| is_public(*ip) && !own.contain(*ip)) {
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
        let none = OwnNetworks::default();
        assert_eq!(choose(&[v6, v4], &none), Some(v4));
        assert_eq!(choose(&[v6], &none), Some(v6));
        assert_eq!(choose(&[v4, home], &none), None);
        assert_eq!(choose(&[home], &none), None);
        assert_eq!(choose(&[], &none), None);
        Ok(())
    }

    /// Both files as they are on a computer with a public address in each protocol. The numbers
    /// of the second lie the wrong way round: `00001D2E` is 46.29.0.0.
    #[test]
    fn a_device_at_home_is_not_public_even_with_a_public_address()
    -> Result<(), std::net::AddrParseError> {
        let if_inet6 = "\
            00000000000000000000000000000001 01 80 10 80       lo\n\
            2a00145040010a010000000000000005 02 40 00 00     wlo1\n\
            fe800000000000000000000000000001 02 40 20 80     wlo1\nnonsense\n";
        let route = "\
            Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
            wlo1\t00000000\t01001D2E\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
            tun0\t00000000\t00000000\t0001\t0\t0\t50\t00000080\t0\t0\t0\n\
            wlo1\t00001D2E\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n\
            wlo1\t0000092E\t01001D2E\t0003\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";
        let own = OwnNetworks::parse(if_inet6, route);
        for (ip, at_home) in [
            ("2a00:1450:4001:a01::99", true),
            ("2a00:1450:4001:aff::99", true),
            ("2a00:1450:4001:b00::99", false),
            ("2606:4700::1111", false),
            ("46.29.0.7", true),
            ("46.29.1.7", false),
            ("46.9.0.7", false),
            ("8.8.8.8", false),
        ] {
            let ip: IpAddr = ip.parse()?;
            assert!(is_public(ip), "{ip}");
            assert_eq!(own.contain(ip), at_home, "{ip}");
            assert_eq!(choose(&[ip], &own).is_none(), at_home, "{ip}");
        }
        assert_eq!(OwnNetworks::parse("", ""), OwnNetworks::default());
        Ok(())
    }
}
