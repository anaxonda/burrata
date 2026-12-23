//! Interface selection independent of policy routes installed by VPN clients.
use std::net::{IpAddr, Ipv4Addr};

#[derive(Clone)]
struct Interface {
    name: String,
    ip: Ipv4Addr,
    layered: bool,
    up: bool,
    point_to_point: bool,
    prefix: u32,
    gateway_metric: Option<u32>,
}

// Walk lower links breadth-first. Bound both depth and the number of devices
// visited, including on a host with large container bridges or cyclic metadata.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn layered<T: Eq + std::hash::Hash + Clone>(
    start: T,
    hardware: impl Fn(&T) -> bool,
    lowers: impl Fn(&T) -> Vec<T>,
) -> Option<bool> {
    let mut seen = std::collections::HashSet::from([start.clone()]);
    let mut queue = std::collections::VecDeque::from([(start, 0)]);
    while let Some((device, depth)) = queue.pop_front() {
        if hardware(&device) {
            return Some(depth != 0);
        }
        if depth == 16 {
            continue;
        }
        for lower in lowers(&device) {
            if seen.len() >= 1024 {
                break;
            }
            if seen.insert(lower.clone()) {
                queue.push_back((lower, depth + 1));
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_layered(root: &std::path::Path, name: &str) -> Option<bool> {
    let devices = root.join("devices");
    let virtual_net = devices.join("virtual/net");
    let start = root.join("class/net").join(name).canonicalize().ok()?;
    layered(
        start,
        |path| path.starts_with(&devices) && !path.starts_with(&virtual_net),
        |path| {
            std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.file_name().as_encoded_bytes().starts_with(b"lower_"))
                .filter_map(|entry| entry.path().canonicalize().ok())
                .collect()
        },
    )
}

#[cfg(any(test, target_os = "macos"))]
fn mac_layered<'a>(config: &'a str, name: &'a str) -> Option<bool> {
    fn numbered(name: &str, prefix: &str) -> bool {
        name.strip_prefix(prefix)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    }
    layered(
        name,
        |n| numbered(n, "en"),
        |n| {
            let mut members = Vec::new();
            for line in config
                .lines()
                .skip_while(|line| line.split_once(':').is_none_or(|(dev, _)| dev != *n))
                .skip(1)
                .take_while(|line| line.starts_with(char::is_whitespace))
            {
                let line = line.trim();
                if numbered(n, "bridge") {
                    members.extend(
                        line.strip_prefix("member: ")
                            .and_then(|s| s.split_whitespace().next()),
                    );
                } else if numbered(n, "bond") {
                    if let Some(list) = line.strip_prefix("bond interfaces:") {
                        members.extend(list.split_whitespace());
                    }
                } else if numbered(n, "vlan") && line.starts_with("vlan:") {
                    members.extend(line.split_once("parent interface:").map(|(_, s)| s.trim()));
                }
            }
            members
        },
    )
}

#[cfg(any(test, windows))]
fn windows_hardware(flags: u8) -> bool {
    // Adapter names and gateway presence cannot prove external switch membership.
    flags & 1 != 0
}

pub(crate) fn unavailable(windows: bool) -> &'static str {
    if windows {
        "No LAN address available. Burrata skips virtual adapters because it can’t tell external Hyper-V switches from internal switches or VPNs. Use a physical Wi-Fi or Ethernet adapter with its own private IPv4 address, or select Tailscale."
    } else {
        "No local network address is available"
    }
}

fn select(interfaces: &[Interface]) -> Option<IpAddr> {
    interfaces
        .iter()
        .filter(|i| {
            i.up && !i.point_to_point
                && i.prefix < 32
                && (i.ip.is_private() || i.ip.is_link_local())
                && (i.layered || !(i.name.starts_with("br-") || i.name.starts_with("bridge")))
                && ![
                    "docker",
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
                i.layered,
                &i.name,
                i.ip,
            )
        })
        .map(|i| i.ip.into())
}

fn keep_or_select(interfaces: &[Interface], bound: Option<IpAddr>) -> Option<IpAddr> {
    let current: Vec<_> = interfaces
        .iter()
        .filter(|i| Some(IpAddr::from(i.ip)) == bound)
        .cloned()
        .collect();
    select(&current).or_else(|| select(interfaces))
}

/// The address to share on. `bound` stays the answer while an eligible interface
/// still has it, so plugging in a cable does not restart a running server.
pub(crate) fn physical(bound: Option<IpAddr>) -> Option<IpAddr> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        keep_or_select(&interfaces(), bound)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = bound;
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
    #[cfg(target_os = "macos")]
    let config = std::process::Command::new("/sbin/ifconfig")
        .arg("-a")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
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
            let kind = linux_layered(std::path::Path::new("/sys"), &name);
            #[cfg(target_os = "macos")]
            let kind = mac_layered(&config, &name);
            let Some(layered) = kind else { continue };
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
                layered,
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
                    || !windows_hardware(row.InterfaceAndOperStatusFlags._bitfield)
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
                        layered: false,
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
            layered: false,
            name: name.into(),
            ip: Ipv4Addr::new(10, 42, n, 2),
            prefix: 24,
            up: true,
            point_to_point: false,
            gateway_metric: None,
        }
    }
    #[test]
    fn a_valid_binding_is_kept() {
        let mut wifi = nic("wifi", 8);
        wifi.gateway_metric = Some(600);
        let mut cable = nic("eth", 9);
        cable.gateway_metric = Some(100);
        let bound = Some(IpAddr::from(wifi.ip));
        let both = [wifi.clone(), cable.clone()];
        assert_eq!(select(&both), Some(cable.ip.into()));
        assert_eq!(keep_or_select(&both, bound), bound);
        assert_eq!(keep_or_select(&both, None), Some(cable.ip.into()));
        wifi.up = false;
        assert_eq!(
            keep_or_select(&[wifi, cable.clone()], bound),
            Some(cable.ip.into())
        );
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

    #[test]
    fn lower_link_depth_is_bounded() {
        let chain = |end| layered(0, |n| *n == end, |n| vec![n + 1]);
        assert_eq!(chain(16), Some(true));
        assert_eq!(chain(17), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stack() {
        use std::{fs, os::unix::fs::symlink};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let class = root.join("class/net");
        fs::create_dir_all(&class).unwrap();
        for name in [
            "eth0",
            "br0",
            "bridge0",
            "br-home",
            "bond0",
            "team0",
            "vlan0",
            "macvlan0",
            "docker0",
            "br-abc",
            "virbr0",
            "veth0",
            "tap0",
            "tun0",
            "wg0",
            "tailscale0",
            "loop1",
            "loop2",
        ] {
            let path = root
                .join(if name == "eth0" {
                    "devices/pci/net"
                } else {
                    "devices/virtual/net"
                })
                .join(name);
            fs::create_dir_all(&path).unwrap();
            symlink(path, class.join(name)).unwrap();
        }
        let link = |upper: &str, lower: &str| {
            symlink(
                class.join(lower),
                class.join(upper).join(format!("lower_{lower}")),
            )
            .unwrap()
        };
        for (upper, lower) in [
            ("br0", "veth0"),
            ("br0", "bond0"),
            ("bond0", "eth0"),
            ("bridge0", "vlan0"),
            ("br-home", "eth0"),
            ("team0", "eth0"),
            ("vlan0", "team0"),
            ("macvlan0", "vlan0"),
            ("docker0", "veth0"),
            ("br-abc", "veth0"),
            ("virbr0", "tap0"),
            ("loop1", "loop2"),
            ("loop2", "loop1"),
        ] {
            link(upper, lower);
        }
        let candidate = |name: &str| {
            linux_layered(root, name).map(|layered| Interface {
                layered,
                ..nic(name, 1)
            })
        };
        for name in [
            "loop1",
            "docker0",
            "br-abc",
            "virbr0",
            "veth0",
            "tap0",
            "tun0",
            "wg0",
            "tailscale0",
            "missing",
        ] {
            assert!(candidate(name).is_none(), "{name}");
        }
        assert!(!candidate("eth0").unwrap().layered);
        for name in [
            "br0", "bridge0", "br-home", "bond0", "team0", "vlan0", "macvlan0",
        ] {
            let i = candidate(name).expect(name);
            assert!(i.layered);
            assert_eq!(select(&[i]), Some(nic(name, 1).ip.into()), "{name}");
        }
    }

    #[test]
    fn gateway_before_hardware() {
        let mut bridge = Interface {
            layered: true,
            ..nic("br0", 1)
        };
        let mut wifi = nic("wifi", 2);
        for (a, b, expected) in [
            (None, None, wifi.ip),
            (Some(20), None, bridge.ip),
            (Some(20), Some(30), bridge.ip),
            (Some(20), Some(20), wifi.ip),
        ] {
            bridge.gateway_metric = a;
            wifi.gateway_metric = b;
            assert_eq!(
                select(&[bridge.clone(), wifi.clone()]),
                Some(expected.into())
            );
        }
    }

    #[test]
    fn mac_stack() {
        let config = "bridge0: flags
  member: bond0 flags=3
bond0: flags
  bond interfaces: en0 en1
vlan0: flags
  vlan: 42 parent interface: en0
bridge1: flags
  member: tap0 flags=3
";
        for name in ["bridge0", "bond0", "vlan0"] {
            let layered = mac_layered(config, name).expect(name);
            assert!(layered);
            assert!(select(&[Interface {
                layered,
                ..nic(name, 1)
            }])
            .is_some());
        }
        assert_eq!(mac_layered(config, "bridge1"), None);
        assert_eq!(mac_layered(config, "en0"), Some(false));
    }

    #[test]
    fn windows_virtual_only() {
        for name in [
            "vEthernet (External Switch)",
            "vEthernet (Default Switch)",
            "vEthernet (WSL)",
            "TAP",
            "Wintun",
        ] {
            let mut i = nic(name, 1);
            i.gateway_metric = Some(0);
            let mut candidates: Vec<_> = windows_hardware(0x80).then_some(i).into_iter().collect();
            assert_eq!(select(&candidates), None);
            let wifi = nic("wifi", 2);
            assert!(windows_hardware(1));
            candidates.push(wifi.clone());
            assert_eq!(select(&candidates), Some(wifi.ip.into()));
        }
        let msg = unavailable(true);
        assert!(msg.contains("Hyper-V") && msg.contains("Wi-Fi") && msg.contains("VPN"));
    }
}
