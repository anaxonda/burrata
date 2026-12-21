//! Interface selection independent of policy routes installed by VPN clients.
use std::net::{IpAddr, Ipv4Addr};

#[derive(Clone)]
struct Interface {
    name: String,
    ip: Ipv4Addr,
    up: bool,
    point_to_point: bool,
    prefix: u32,
    gateway_metric: Option<u32>,
}

fn select(interfaces: &[Interface]) -> Option<IpAddr> {
    interfaces
        .iter()
        .filter(|i| {
            i.up && !i.point_to_point
                && i.prefix < 32
                && (i.ip.is_private() || i.ip.is_link_local())
                && ![
                    "docker",
                    "br-",
                    "virbr",
                    "veth",
                    "vmnet",
                    "vboxnet",
                    "tailscale",
                    "tun",
                    "utun",
                    "tap",
                    "wg",
                    "ppp",
                    "awdl",
                    "llw",
                    "bridge",
                    "zt",
                    "vpn",
                ]
                .iter()
                .any(|p| i.name.starts_with(p))
        })
        .min_by_key(|i| {
            (
                i.ip.is_link_local(),
                i.gateway_metric.is_none(),
                i.gateway_metric,
                &i.name,
                i.ip,
            )
        })
        .map(|i| i.ip.into())
}

pub(crate) fn physical() -> Option<IpAddr> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        select(&interfaces())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn gateways(routes: &str) -> Vec<(&str, u32)> {
    routes
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            if fields.next()? != "00000000" || fields.next()? == "00000000" {
                return None;
            }
            let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
            let metric = fields.nth(2)?.parse().ok()?;
            (flags & 3 == 3 && fields.next()? == "00000000").then_some((name, metric))
        })
        .collect()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn interfaces() -> Vec<Interface> {
    #[cfg(target_os = "linux")]
    let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    #[cfg(target_os = "linux")]
    let defaults = gateways(&routes);
    #[cfg(target_os = "macos")]
    let routes = std::process::Command::new("/usr/sbin/netstat")
        .args(["-rn", "-f", "inet"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    let defaults: Vec<_> = routes
        .lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            if f.next()? != "default" {
                return None;
            }
            f.next()?;
            let flags = f.next()?;
            (flags.contains('G') && !flags.contains('I')).then_some((f.next()?, 0))
        })
        .collect();
    let mut result = Vec::new();
    // SAFETY: getifaddrs owns this list until freeifaddrs. Only read IPv4
    // entries with a netmask, copying all data before freeing the list.
    unsafe {
        let mut head = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return result;
        }
        let mut cursor = head;
        while let Some(entry) = cursor.as_ref() {
            cursor = entry.ifa_next;
            let flags = entry.ifa_flags as i32;
            if entry.ifa_addr.is_null()
                || entry.ifa_netmask.is_null()
                || (*entry.ifa_addr).sa_family as i32 != libc::AF_INET
                || flags & libc::IFF_LOOPBACK != 0
            {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(entry.ifa_name)
                .to_string_lossy()
                .into_owned();
            #[cfg(target_os = "linux")]
            if std::path::Path::new("/sys/devices/virtual/net")
                .join(&name)
                .exists()
            {
                continue;
            }
            #[cfg(target_os = "macos")]
            if !name.starts_with("en") {
                continue;
            }
            let ip = (*entry.ifa_addr.cast::<libc::sockaddr_in>())
                .sin_addr
                .s_addr
                .to_ne_bytes()
                .into();
            let prefix = (*entry.ifa_netmask.cast::<libc::sockaddr_in>())
                .sin_addr
                .s_addr
                .count_ones();
            result.push(Interface {
                gateway_metric: defaults
                    .iter()
                    .filter(|(n, _)| *n == name)
                    .map(|(_, m)| *m)
                    .min(),
                name,
                ip,
                prefix,
                up: flags & libc::IFF_UP != 0 && flags & libc::IFF_RUNNING != 0,
                point_to_point: flags & libc::IFF_POINTOPOINT != 0,
            });
        }
        libc::freeifaddrs(head);
    }
    result
}

#[cfg(windows)]
fn interfaces() -> Vec<Interface> {
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };
    let mut result = Vec::new();
    let mut bytes = 15000u32;
    // SAFETY: the adapter and unicast lists point inside the aligned
    // caller-owned allocation. Follow them only on success and copy out IPv4.
    unsafe {
        for _ in 0..3 {
            let mut storage = vec![0u64; (bytes as usize).div_ceil(8)];
            let mut cursor = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            match GetAdaptersAddresses(
                AF_INET.into(),
                GAA_FLAG_INCLUDE_GATEWAYS,
                std::ptr::null(),
                cursor,
                &mut bytes,
            ) {
                ERROR_BUFFER_OVERFLOW => continue,
                0 => {}
                _ => break,
            }
            while let Some(adapter) = cursor.as_ref() {
                cursor = adapter.Next;
                let mut row = MIB_IF_ROW2 {
                    InterfaceLuid: adapter.Luid,
                    ..Default::default()
                };
                // HardwareInterface is the low bit. Also exclude PPP and tunnel types.
                if !matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
                    || GetIfEntry2(&mut row) != 0
                    || row.InterfaceAndOperStatusFlags._bitfield & 1 == 0
                {
                    continue;
                }
                let mut address = adapter.FirstUnicastAddress;
                while let Some(a) = address.as_ref() {
                    address = a.Next;
                    let socket = a.Address.lpSockaddr;
                    if socket.is_null() || (*socket).sa_family != AF_INET {
                        continue;
                    }
                    result.push(Interface {
                        name: row.InterfaceIndex.to_string(),
                        ip: (*socket.cast::<SOCKADDR_IN>())
                            .sin_addr
                            .S_un
                            .S_addr
                            .to_ne_bytes()
                            .into(),
                        prefix: a.OnLinkPrefixLength.into(),
                        up: adapter.OperStatus == IfOperStatusUp,
                        point_to_point: false,
                        gateway_metric: (!adapter.FirstGatewayAddress.is_null())
                            .then_some(adapter.Ipv4Metric),
                    });
                }
            }
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn nic(name: &str, n: u8) -> Interface {
        Interface {
            name: name.into(),
            ip: Ipv4Addr::new(10, 42, n, 2),
            prefix: 24,
            up: true,
            point_to_point: false,
            gateway_metric: None,
        }
    }
    #[test]
    fn lan_selection() {
        let wifi = nic("wifi", 8);
        let vpn = Interface {
            prefix: 32,
            point_to_point: true,
            gateway_metric: Some(0),
            ..nic("client", 1)
        };
        assert_eq!(select(&[]), None);
        assert_eq!(
            select(&[Interface {
                point_to_point: true,
                ..nic("peer", 3)
            }]),
            None
        );
        assert_eq!(
            select(&[Interface {
                prefix: 32,
                ..nic("client", 3)
            }]),
            None
        );
        assert_eq!(select(std::slice::from_ref(&vpn)), None);
        let mut candidates = vec![
            vpn,
            Interface {
                up: false,
                ..nic("down", 2)
            },
            Interface {
                ip: Ipv4Addr::new(100, 90, 1, 4),
                ..nic("other", 3)
            },
            Interface {
                ip: Ipv4Addr::LOCALHOST,
                ..nic("lo", 4)
            },
            Interface {
                ip: Ipv4Addr::new(203, 0, 113, 5),
                ..nic("public", 5)
            },
        ];
        for name in [
            "docker0",
            "br-abc",
            "virbr0",
            "veth0",
            "tailscale0",
            "utun0",
            "wg0",
        ] {
            candidates.push(nic(name, 6));
        }
        assert_eq!(select(&candidates), None);
        candidates.push(wifi.clone());
        assert_eq!(select(&candidates), Some(wifi.ip.into()));
        let eth = nic("eth0", 9);
        candidates.push(eth.clone());
        assert_eq!(select(&candidates), Some(eth.ip.into()));
        candidates.reverse();
        assert_eq!(select(&candidates), Some(eth.ip.into()));
        candidates.push(Interface {
            gateway_metric: Some(20),
            ..wifi.clone()
        });
        assert_eq!(select(&candidates), Some(wifi.ip.into()));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn lan_main_default() {
        assert_eq!(gateways("wifi 00000000 01002A0A 0003 0 0 500 00000000\ntun 00000000 01002A0A 0003 0 0 0 00000080"),vec![("wifi",500)]);
    }
}
