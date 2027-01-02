//! The addresses of this machine and the networks it is directly on. Devices at home have global
//! IPv6 addresses too, so an address can be public and still be the router or a NAS next to it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// True for globally routable unicast addresses only.
pub fn is_public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_documentation()
        || o[0] == 0
        || o[0] >= 240
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 198 && matches!(o[1], 18 | 19))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return public_v4(mapped);
    }
    let s = ip.segments();
    // Only global unicast 2000::/3.
    if (s[0] & 0xe000) != 0x2000 || (s[0] == 0x2001 && s[1] == 0x0db8) {
        return false;
    }
    let embedded =
        |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    // 6to4 (2002::/16) and NAT64 (64:ff9b::/96 is outside 2000::/3 already)
    // carry an IPv4 address that must itself be public.
    if s[0] == 0x2002 {
        return public_v4(embedded(s[1], s[2]));
    }
    true
}

/// Whether a public-only fetch must not reach one of `addresses`.
pub fn near(own: Option<Vec<Network>>, addresses: &[SocketAddr]) -> bool {
    addresses.iter().any(|address| match (address.ip(), &own) {
        // Teredo carries the address of a device behind a home router.
        (IpAddr::V6(ip), _) if ip.segments()[..2] == [0x2001, 0] => true,
        // Without the list a neighbour cannot be told from the internet.
        (IpAddr::V6(_), None) => true,
        (IpAddr::V4(_), None) => false,
        (ip, Some(own)) => {
            contains(own, ip)
                || matches!(ip, IpAddr::V6(v6) if embedded_v4(v6)
                        .is_some_and(|v4| contains(own, v4)))
        }
    })
}

/// Whether a station of the public directory must not be fetched from `addresses`. Without the
/// list of networks it is refused for IPv4 as for IPv6.
pub fn near_station(own: Option<Vec<Network>>, addresses: &[SocketAddr]) -> bool {
    own.is_none() || near(own, addresses)
}

/// An address of this machine with the length of its on-link prefix.
pub type Network = (IpAddr, u8);

/// Every address of this machine, or `None` when the system does not say.
pub fn read() -> Option<Vec<Network>> {
    system().filter(|found| !found.is_empty())
}

/// Whether `ip` is in the network of one of `networks`.
pub(crate) fn contains(networks: &[Network], ip: IpAddr) -> bool {
    networks.iter().any(|(own, prefix)| match (own, ip) {
        (IpAddr::V4(own), IpAddr::V4(ip)) => {
            let shift = 32 - u32::from(shared(*prefix, 32));
            u32::from(*own).checked_shr(shift) == u32::from(ip).checked_shr(shift)
        }
        (IpAddr::V6(own), IpAddr::V6(ip)) => {
            // DHCPv6 and privacy addresses can be listed as /128 while their network is a /64.
            let shift = 128 - u32::from(shared(*prefix, 128).min(64));
            u128::from(*own).checked_shr(shift) == u128::from(ip).checked_shr(shift)
        }
        _ => false,
    })
}

/// A tunnel can be listed without a prefix: then only the address itself is known.
fn shared(prefix: u8, bits: u8) -> u8 {
    if prefix == 0 {
        bits
    } else {
        prefix.min(bits)
    }
}

/// The IPv4 address an IPv6 one stands for (mapped, or 6to4).
pub(crate) fn embedded_v4(ip: Ipv6Addr) -> Option<IpAddr> {
    let s = ip.segments();
    ip.to_ipv4_mapped()
        .or_else(|| (s[0] == 0x2002).then(|| (u32::from(s[1]) << 16 | u32::from(s[2])).into()))
        .map(IpAddr::V4)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
fn system() -> Option<Vec<Network>> {
    /// SAFETY: `address` is null or a socket address the system wrote for its own family.
    unsafe fn ip(address: *const libc::sockaddr) -> Option<IpAddr> {
        match i32::from(address.as_ref()?.sa_family) {
            libc::AF_INET => {
                let socket = address.cast::<libc::sockaddr_in>().read_unaligned();
                Some(IpAddr::from(socket.sin_addr.s_addr.to_ne_bytes()))
            }
            libc::AF_INET6 => {
                let socket = address.cast::<libc::sockaddr_in6>().read_unaligned();
                Some(IpAddr::from(socket.sin6_addr.s6_addr))
            }
            _ => None,
        }
    }
    let mut found = Vec::new();
    // SAFETY: getifaddrs owns this list until freeifaddrs; everything is copied before that.
    unsafe {
        let mut head = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return None;
        }
        let mut cursor = head;
        while let Some(entry) = cursor.as_ref() {
            cursor = entry.ifa_next;
            let Some(address) = ip(entry.ifa_addr) else {
                continue;
            };
            let prefix = match ip(entry.ifa_netmask) {
                Some(IpAddr::V4(mask)) => u32::from(mask).leading_ones(),
                Some(IpAddr::V6(mask)) => u128::from(mask).leading_ones(),
                None => 0,
            };
            found.push((address, prefix as u8));
        }
        libc::freeifaddrs(head);
    }
    Some(found)
}

#[cfg(windows)]
fn system() -> Option<Vec<Network>> {
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::IpHelper::*,
        Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6},
    };
    let mut bytes = 15000u32;
    for _ in 0..3 {
        let mut storage = vec![0u64; (bytes as usize).div_ceil(8)];
        let mut cursor = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut found = Vec::new();
        // SAFETY: the lists point inside `storage`, are followed only on success, and every
        // socket address is read as its own family says.
        unsafe {
            match GetAdaptersAddresses(
                AF_UNSPEC.into(),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                std::ptr::null(),
                cursor,
                &mut bytes,
            ) {
                ERROR_BUFFER_OVERFLOW => continue,
                0 => {}
                _ => return None,
            }
            while let Some(adapter) = cursor.as_ref() {
                cursor = adapter.Next;
                let mut unicast = adapter.FirstUnicastAddress;
                while let Some(entry) = unicast.as_ref() {
                    unicast = entry.Next;
                    let socket = entry.Address.lpSockaddr;
                    if socket.is_null() {
                        continue;
                    }
                    let address = match (*socket).sa_family {
                        AF_INET => {
                            let socket = socket.cast::<SOCKADDR_IN>().read_unaligned();
                            IpAddr::from(socket.sin_addr.S_un.S_addr.to_ne_bytes())
                        }
                        AF_INET6 => {
                            let socket = socket.cast::<SOCKADDR_IN6>().read_unaligned();
                            IpAddr::from(socket.sin6_addr.u.Byte)
                        }
                        _ => continue,
                    };
                    found.push((address, entry.OnLinkPrefixLength));
                }
            }
        }
        return Some(found);
    }
    None
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "android",
    windows
)))]
fn system() -> Option<Vec<Network>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_lists_its_loopback_address() {
        let found = read().expect("interfaces");
        assert!(contains(&found, "127.0.0.1".parse().unwrap()));
        assert!(!contains(&found, "8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn a_directory_station_needs_the_list_of_networks() {
        let public: [SocketAddr; 1] = ["8.8.8.8:80".parse().unwrap()];
        assert!(near_station(None, &public));
        assert!(!near_station(
            Some(vec![("93.184.216.34".parse().unwrap(), 32)]),
            &public
        ));
    }

    #[test]
    fn a_neighbour_is_in_the_network_of_an_address() {
        let own = |list: &[(&str, u8)]| -> Vec<Network> {
            list.iter()
                .map(|(ip, prefix)| (ip.parse().unwrap(), *prefix))
                .collect()
        };
        let home = own(&[("2a02:8071:1:2::10", 64), ("93.184.216.34", 24)]);
        for (ip, inside) in [
            ("2a02:8071:1:2:aaaa::1", true),
            ("2a02:8071:1:3::1", false),
            ("93.184.216.1", true),
            ("93.184.217.1", false),
        ] {
            assert_eq!(contains(&home, ip.parse().unwrap()), inside, "{ip}");
        }
        let dhcp = own(&[("2a02:8071:1:2::10", 128)]);
        assert!(contains(&dhcp, "2a02:8071:1:2::99".parse().unwrap()));
        let tunnel = own(&[("93.184.216.34", 0)]);
        assert!(contains(&tunnel, "93.184.216.34".parse().unwrap()));
        assert!(!contains(&tunnel, "93.184.216.35".parse().unwrap()));
        assert_eq!(
            embedded_v4("2002:5db8:d822::1".parse().unwrap()),
            Some("93.184.216.34".parse().unwrap())
        );
    }
}
