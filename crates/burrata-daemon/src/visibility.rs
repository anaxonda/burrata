//! Where a server can be reached from: the Tailscale network, the local network, and the plain
//! HTTP guest/party port (local network only). Saved in `daemon.json` (`visibleOn`, `guestHttp`),
//! changed by the owner with `set_server_visibility`, and applied by a supervised restart.
use crate::tokens::Tier;
use serde_json::{json, Value};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
};

/// The port the guest page listens on when none is chosen (the party listener's default).
pub const DEFAULT_GUEST_PORT: u16 = crate::plain_http::DEFAULT_PLAIN_PORT;
/// The HTTPS port when the file and command line name none.
pub const DEFAULT_PORT: u16 = 8787;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VisibleOn {
    #[serde(default)]
    pub tailscale: bool,
    #[serde(default)]
    pub local_network: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestHttp {
    #[serde(default)]
    pub enabled: bool,
    // Existing LAN Party installations must not acquire ordinary Guest access.
    #[serde(default)]
    pub allow_ordinary_guests: bool,
    pub port: Option<u16>,
}

/// The addresses a configuration asks the daemon to listen on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Binds {
    /// HTTPS listeners (the first is the primary one).
    pub https: Vec<SocketAddr>,
    /// The guest page: plain HTTP on the local network address, if wanted and possible.
    pub guest: Option<SocketAddr>,
}

fn tailscale_range(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
}

/// The local network address another device on the network would reach this machine by, never
/// the Tailscale one (a default route over the tailnet is not "the local network").
pub fn local_network_ip() -> Option<IpAddr> {
    party_lan_ip(crate::chain::primary_lan_ip())
}

/// Explain the desktop selection policy even when the LAN control is disabled.
pub fn desktop_lan_unavailable() -> &'static str {
    crate::lan::unavailable(cfg!(windows))
}

/// Desktop auto-binding must never migrate to a VPN when Wi-Fi drops.
pub fn desktop_lan_ip() -> Option<IpAddr> {
    crate::lan::physical(None)
}

/// Like [`desktop_lan_ip`], but keeps `bound` while this computer still has it.
pub fn desktop_lan_ip_keeping(bound: Option<IpAddr>) -> Option<IpAddr> {
    crate::lan::physical(bound)
}

pub(crate) fn party_lan_ip(ip: Option<IpAddr>) -> Option<IpAddr> {
    ip.filter(|ip| {
        let ip = ip.to_canonical();
        let tailnet_v6 =
            matches!(ip, IpAddr::V6(ip) if ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0]);
        crate::chain::is_lan_peer(ip) && !ip.is_loopback() && !tailscale_range(ip) && !tailnet_v6
    })
}

/// What the file asks for, resolved against the addresses this machine has. Pure, so it can be
/// tested: the addresses come in as arguments.
pub fn resolve(
    visible: VisibleOn,
    guest: Option<GuestHttp>,
    port: u16,
    tailscale_ip: Option<IpAddr>,
    lan_ip: Option<IpAddr>,
) -> Binds {
    let mut https = Vec::new();
    if visible.tailscale {
        if let Some(ip) = tailscale_ip {
            https.push(SocketAddr::new(ip, port));
        }
    }
    let lan_ip = party_lan_ip(lan_ip);
    let lan = visible.local_network.then_some(lan_ip).flatten();
    if let Some(ip) = lan {
        https.push(SocketAddr::new(ip, port));
    }
    // The guest-only listener is independent of owner HTTPS visibility.
    let guest = guest.filter(|g| g.enabled).and_then(|guest| {
        lan_ip.map(|ip| SocketAddr::new(ip, guest.port.unwrap_or(DEFAULT_GUEST_PORT)))
    });
    Binds { https, guest }
}

/// Whether this process is run by a service manager that starts it again after it exits.
pub fn supervised() -> bool {
    // systemd sets these for every service it runs.
    std::env::var_os("INVOCATION_ID").is_some() || std::env::var_os("BURRATA_SUPERVISED").is_some()
}

fn read_file(data_dir: &Path) -> Result<serde_json::Map<String, Value>, String> {
    match std::fs::read(data_dir.join(crate::FileConfig::FILE)) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| "daemon.json is not a JSON object".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(error) => Err(format!("cannot read daemon.json: {error}")),
    }
}

/// Save `visibleOn` and `guestHttp`, touching nothing else in `daemon.json`.
fn save(data_dir: &Path, visible: VisibleOn, guest: GuestHttp) -> Result<(), String> {
    let mut file = read_file(data_dir)?;
    file.insert(
        "visibleOn".into(),
        json!({"tailscale": visible.tailscale, "localNetwork": visible.local_network}),
    );
    let mut guest_json = json!({"enabled": guest.enabled});
    if guest.allow_ordinary_guests {
        guest_json["allowOrdinaryGuests"] = json!(true);
    }
    if let Some(port) = guest.port {
        guest_json["port"] = json!(port);
    }
    file.insert("guestHttp".into(), guest_json);
    let path = data_dir.join(crate::FileConfig::FILE);
    let temp = data_dir.join(format!("{}.tmp", crate::FileConfig::FILE));
    std::fs::write(
        &temp,
        serde_json::to_vec_pretty(&Value::Object(file)).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("cannot write daemon.json: {e}"))?;
    std::fs::rename(&temp, &path).map_err(|e| format!("cannot write daemon.json: {e}"))
}

/// What is running now, as `main` resolved it at start.
#[derive(Debug, Clone, Default)]
pub struct Running {
    pub https: Vec<SocketAddr>,
    pub guest: Option<SocketAddr>,
    pub ordinary_lan_guests: bool,
    pub tailscale_ip: Option<IpAddr>,
    pub lan_ip: Option<IpAddr>,
    pub port: u16,
}

pub fn status(data_dir: &Path, running: &Running) -> Result<Value, String> {
    let file = crate::FileConfig::load(data_dir)?;
    let mut result = render(file.visible_on, file.guest_http, running, supervised());
    result["guestHttp"]["allowOrdinaryGuests"] = json!(file
        .guest_http
        .is_some_and(|guest| guest.allow_ordinary_guests));
    result["running"]["ordinaryLanGuests"] = json!(running.ordinary_lan_guests);
    result["note"] = json!("Local guest traffic is not encrypted. Owner devices always use HTTPS.");
    Ok(result)
}

/// The status answer for a saved choice (`None`: infer it from what runs). Every host renders
/// the same shape: a headless server from `daemon.json`, the desktop and phone from their
/// own saved sharing choice.
pub fn render(
    saved: Option<VisibleOn>,
    guest: Option<GuestHttp>,
    running: &Running,
    can_restart: bool,
) -> Value {
    let saved = saved.unwrap_or(VisibleOn {
        tailscale: running
            .https
            .iter()
            .any(|a| running.tailscale_ip.is_some_and(|ip| a.ip() == ip)),
        local_network: running
            .https
            .iter()
            .any(|a| running.lan_ip.is_some_and(|ip| a.ip() == ip) || a.ip().is_unspecified()),
    });
    let guest = guest.unwrap_or(GuestHttp {
        enabled: running.guest.is_some(),
        allow_ordinary_guests: false,
        port: running.guest.map(|a| a.port()),
    });
    let now = |wanted: &dyn Fn(&SocketAddr) -> bool| running.https.iter().any(wanted);
    json!({
        "visibleOn": {"tailscale": saved.tailscale, "localNetwork": saved.local_network},
        "guestHttp": {"enabled": guest.enabled, "port": guest.port.unwrap_or(DEFAULT_GUEST_PORT)},
        "running": {
            "tailscale": now(&|a| running.tailscale_ip.is_some_and(|ip| a.ip() == ip)),
            "localNetwork": now(&|a| running.lan_ip.is_some_and(|ip| a.ip() == ip) || a.ip().is_unspecified()),
            "guestHttp": running.guest.map(|a| a.to_string()),
            "listening": running.https.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
        },
        "available": {
            "tailscale": running.tailscale_ip.map(|ip| ip.to_string()),
            "localNetwork": running.lan_ip.map(|ip| ip.to_string()),
        },
        "port": running.port,
        "canRestart": can_restart,
        "note": "The Party guest page uses plain HTTP on the local network. Owner devices and ordinary guest sign-ins use HTTPS. Guest browsers keep their sign-in per address, so reserve the machine’s address in the router.",
    })
}

/// A validated change.
pub struct Plan {
    pub visible: VisibleOn,
    pub guest: GuestHttp,
    pub warnings: Vec<String>,
    pub wants: Binds,
}

/// Check a `set_server_visibility` request against the current status; no side effects.
pub fn plan(
    current: &Value,
    running: &Running,
    args: &Value,
    caller_tier: Option<Tier>,
) -> Result<Plan, String> {
    if caller_tier.is_some_and(|tier| tier < Tier::Manage) {
        return Err("only an owner device can change where this server is visible".into());
    }
    let flag = |key: &str, now: &Value| match args.get(key) {
        None | Some(Value::Null) => Ok(now.as_bool().unwrap_or(false)),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{key} must be true or false")),
    };
    let visible = VisibleOn {
        tailscale: flag("tailscale", &current["visibleOn"]["tailscale"])?,
        local_network: flag("localNetwork", &current["visibleOn"]["localNetwork"])?,
    };
    let guest_enabled = flag("guestHttp", &current["guestHttp"]["enabled"])?;
    let ordinary = &current["guestHttp"]["allowOrdinaryGuests"];
    if args.get("ordinaryLanGuests").is_some() && ordinary.is_null() {
        return Err("ordinary LAN guests are not supported on this host".into());
    }
    let allow_ordinary_guests = flag("ordinaryLanGuests", ordinary)? && guest_enabled;
    let port = match args.get("guestPort") {
        None | Some(Value::Null) => current["guestHttp"]["port"].as_u64().map(|p| p as u16),
        Some(v) => Some(
            v.as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p >= 1024)
                .ok_or("guestPort must be 1024 to 65535")?,
        ),
    };
    if !visible.tailscale && !visible.local_network && caller_tier.is_some() {
        // Cutting every address would lock the owner out of the very page that asked.
        return Err("turn at least one of Tailscale and Local network on; this server would otherwise be unreachable from other devices, including this page".into());
    }
    if let Some(p) = port {
        if p == running.port && guest_enabled {
            return Err("the guest port must differ from the HTTPS port".into());
        }
    }
    let guest = GuestHttp {
        enabled: guest_enabled,
        allow_ordinary_guests,
        port,
    };
    let wants = resolve(
        visible,
        Some(guest),
        running.port,
        running.tailscale_ip,
        running.lan_ip,
    );
    let mut warnings = Vec::new();
    if visible.tailscale && running.tailscale_ip.is_none() {
        warnings.push(
            "Tailscale was not found on this machine, so it will not be used until it runs"
                .to_owned(),
        );
    }
    if (visible.local_network || guest_enabled) && running.lan_ip.is_none() {
        warnings.push("no local network address was found".to_owned());
    }
    Ok(Plan {
        visible,
        guest,
        warnings,
        wants,
    })
}

/// `set_server_visibility`: validate, save, and say whether the server restarts itself. The
/// caller has already been checked as an owner-tier device (or the machine itself).
pub fn set(
    data_dir: &Path,
    running: &Running,
    args: &Value,
    caller_tier: Option<Tier>,
) -> Result<(Value, bool), String> {
    let current = status(data_dir, running)?;
    let Plan {
        visible,
        guest,
        warnings,
        wants,
    } = plan(&current, running, args, caller_tier)?;
    if caller_tier.is_some() && wants.https.is_empty() {
        return Err(
            "keep at least one available network on so this server remains reachable".into(),
        );
    }
    save(data_dir, visible, guest)?;
    let unchanged = wants.https == running.https
        && wants.guest == running.guest
        && (wants.guest.is_some() && guest.allow_ordinary_guests) == running.ordinary_lan_guests;
    let restart = !unchanged && supervised();
    let mut result = status(data_dir, running)?;
    result["saved"] = json!(true);
    result["restarting"] = json!(restart);
    result["warnings"] = json!(warnings);
    result["willListenOn"] = json!(wants
        .https
        .iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>());
    if !unchanged && !restart {
        result["note"] = json!("Saved. This server is not run by a service manager, so it cannot restart itself: restart it for the change to take effect.");
    }
    Ok((result, restart))
}

pub fn loopback() -> IpAddr {
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Option<IpAddr> {
        Some(text.parse().unwrap())
    }

    #[test]
    fn each_choice_binds_only_its_own_address() {
        let both = resolve(
            VisibleOn {
                tailscale: true,
                local_network: true,
            },
            Some(GuestHttp {
                enabled: true,
                allow_ordinary_guests: false,
                port: None,
            }),
            8787,
            ip("100.74.67.100"),
            ip("192.168.20.225"),
        );
        assert_eq!(
            both.https,
            vec![
                "100.74.67.100:8787".parse().unwrap(),
                "192.168.20.225:8787".parse().unwrap()
            ]
        );
        assert_eq!(both.guest, Some("192.168.20.225:8788".parse().unwrap()));
        let tailnet_only = resolve(
            VisibleOn {
                tailscale: true,
                local_network: false,
            },
            Some(GuestHttp {
                enabled: true,
                allow_ordinary_guests: false,
                port: Some(9000),
            }),
            8787,
            ip("100.74.67.100"),
            ip("192.168.20.225"),
        );
        assert_eq!(
            tailnet_only.https,
            vec!["100.74.67.100:8787".parse().unwrap()]
        );
        assert_eq!(
            tailnet_only.guest,
            Some("192.168.20.225:9000".parse().unwrap())
        );
        let tailnet = VisibleOn {
            tailscale: true,
            local_network: false,
        };
        let party = Some(GuestHttp {
            enabled: true,
            allow_ordinary_guests: false,
            port: None,
        });
        for unavailable in [
            None,
            ip("0.0.0.0"),
            ip("127.0.0.1"),
            ip("100.74.67.100"),
            ip("fd7a:115c:a1e0::123"),
        ] {
            let resolved = resolve(tailnet, party, 8787, ip("100.74.67.100"), unavailable);
            assert_eq!(resolved.https, tailnet_only.https);
            assert_eq!(resolved.guest, None);
        }
        let disabled = resolve(
            tailnet,
            Some(GuestHttp {
                enabled: false,
                allow_ordinary_guests: false,
                port: Some(9000),
            }),
            8787,
            ip("100.74.67.100"),
            ip("192.168.20.225"),
        );
        assert_eq!(disabled.https, tailnet_only.https);
        assert_eq!(disabled.guest, None);
        let lan_only = resolve(
            VisibleOn {
                tailscale: false,
                local_network: true,
            },
            None,
            8787,
            ip("100.74.67.100"),
            ip("192.168.20.225"),
        );
        assert_eq!(lan_only.https, vec!["192.168.20.225:8787".parse().unwrap()]);
        // An address the machine does not have is skipped, not guessed.
        let none = resolve(
            VisibleOn {
                tailscale: true,
                local_network: true,
            },
            None,
            8787,
            None,
            None,
        );
        assert!(none.https.is_empty());
    }

    #[test]
    fn the_tailscale_address_is_never_taken_for_the_local_network() {
        assert!(tailscale_range("100.74.67.100".parse().unwrap()));
        assert!(!tailscale_range("192.168.1.2".parse().unwrap()));
        assert!(!tailscale_range("100.63.0.1".parse().unwrap()));
    }

    #[test]
    fn a_remote_owner_cannot_leave_only_an_unavailable_network_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.json");
        let initial = r#"{"visibleOn":{"tailscale":true,"localNetwork":true}}"#;
        std::fs::write(&path, initial).unwrap();
        let running = Running {
            https: vec!["192.168.20.225:8787".parse().unwrap()],
            lan_ip: ip("192.168.20.225"),
            port: 8787,
            ..Default::default()
        };
        let error = set(
            dir.path(),
            &running,
            &json!({"localNetwork": false}),
            Some(Tier::Manage),
        )
        .unwrap_err();
        assert!(error.contains("at least one available network"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), initial);
    }

    #[test]
    fn ordinary_lan_guests_are_explicit_and_do_not_enable_owner_lan() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("daemon.json"),
            r#"{"visibleOn":{"tailscale":true,"localNetwork":false},"guestHttp":{"enabled":true}}"#,
        )
        .unwrap();
        let running = Running {
            https: vec!["100.74.67.100:8787".parse().unwrap()],
            guest: Some("192.168.20.225:8788".parse().unwrap()),
            tailscale_ip: ip("100.74.67.100"),
            lan_ip: ip("192.168.20.225"),
            port: 8787,
            ..Default::default()
        };
        let initial = status(dir.path(), &running).unwrap();
        assert_eq!(initial["guestHttp"]["allowOrdinaryGuests"], false);
        let (enabled, _) = set(
            dir.path(),
            &running,
            &json!({"ordinaryLanGuests": true}),
            Some(Tier::Manage),
        )
        .unwrap();
        assert_eq!(enabled["willListenOn"], json!(["100.74.67.100:8787"]));
        assert_eq!(enabled["guestHttp"]["allowOrdinaryGuests"], true);
        assert_eq!(enabled["running"]["ordinaryLanGuests"], false);
        let (disabled, _) = set(
            dir.path(),
            &running,
            &json!({"guestHttp": false}),
            Some(Tier::Manage),
        )
        .unwrap();
        assert_eq!(disabled["guestHttp"]["allowOrdinaryGuests"], false);
    }

    #[test]
    fn saving_keeps_every_other_setting_and_validates_the_request() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("daemon.json"),
            r#"{"tlsSans":["junco"],"onlyLocalChanges":true}"#,
        )
        .unwrap();
        let running = Running {
            https: vec!["100.74.67.100:8787".parse().unwrap()],
            tailscale_ip: ip("100.74.67.100"),
            lan_ip: ip("192.168.20.225"),
            port: 8787,
            ..Default::default()
        };
        // Only owner devices may change it.
        assert!(set(
            dir.path(),
            &running,
            &json!({"guestHttp": true}),
            Some(Tier::Control)
        )
        .is_err());
        // Never lock the owner out.
        assert!(set(
            dir.path(),
            &running,
            &json!({"tailscale": false}),
            Some(Tier::Manage)
        )
        .is_err());
        let (party_only_on_lan, _) = set(
            dir.path(),
            &running,
            &json!({"guestHttp": true}),
            Some(Tier::Manage),
        )
        .unwrap();
        assert_eq!(party_only_on_lan["visibleOn"]["localNetwork"], false);
        assert_eq!(party_only_on_lan["guestHttp"]["enabled"], true);
        assert_eq!(
            party_only_on_lan["willListenOn"],
            json!(["100.74.67.100:8787"])
        );
        assert!(set(
            dir.path(),
            &running,
            &json!({"localNetwork": true, "guestHttp": true, "guestPort": 8787}),
            Some(Tier::Manage)
        )
        .is_err());
        let (result, _) = set(
            dir.path(),
            &running,
            &json!({"localNetwork": true, "guestHttp": true}),
            Some(Tier::Manage),
        )
        .unwrap();
        assert_eq!(result["saved"], true);
        assert_eq!(
            result["willListenOn"],
            json!(["100.74.67.100:8787", "192.168.20.225:8787"])
        );
        let file: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("daemon.json")).unwrap())
                .unwrap();
        assert_eq!(file["tlsSans"], json!(["junco"]));
        assert_eq!(file["onlyLocalChanges"], true);
        assert_eq!(
            file["visibleOn"],
            json!({"tailscale": true, "localNetwork": true})
        );
        assert_eq!(file["guestHttp"], json!({"enabled": true, "port": 8788}));
        // The file still loads as a config.
        let loaded = crate::FileConfig::load(dir.path()).unwrap();
        assert_eq!(loaded.visible_on.unwrap().local_network, true);
    }
}
