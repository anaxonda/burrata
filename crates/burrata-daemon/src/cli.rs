//! The headless player's command line, used by the `burrata-daemon` binary and by the app's
//! `--player` mode.
use crate::{default_data_dir, start, DaemonConfig, FileConfig, DEFAULT_LISTEN};
use std::{net::SocketAddr, path::PathBuf, process::ExitCode, time::Duration};

const HELP: &str = "burrata-daemon: headless Burrata automation server

USAGE:
    burrata-daemon [OPTIONS]
    burrata-daemon [--data-dir DIR] token create|list|revoke ...   (device tokens)
    burrata-daemon [--data-dir DIR] fingerprint                    (TLS certificate fingerprint)
    burrata-daemon [--data-dir DIR] tls status|set-dns-token|ca    (browser HTTPS setup)
    burrata-daemon [--data-dir DIR] manage status|enable|disable   (remote management, set on the server)
    burrata-daemon [--data-dir DIR] pair [--ttl SECONDS] [--json]           (pair a browser: QR + short code)
    burrata-daemon [--data-dir DIR] guest create [--ttl SECONDS] [--network-wide | --close-network-wide]

OPTIONS:
    --data-dir DIR      daemon data directory (store, history, discovery files).
                        Default: a daemon-specific directory (org.burrata.daemon
                        under the user data dir), never the desktop app's.
    --listen ADDR       address to serve on (default 127.0.0.1:0, an ephemeral
                        loopback port; the port is written to automation.json)
    --allow-network     accept a non-loopback --listen address. The network
                        listener serves HTTPS only (self-signed certificate
                        created on first run; its SHA-256 fingerprint is
                        printed so clients can pin it) and accepts only
                        device tokens from `token create`. A loopback HTTP
                        listener still serves the local discovery files.
    --tls-san NAME      extra certificate name (host or IP), repeatable;
                        only used when the certificate is first created
    --window-access     add the owner window's routes on the loopback listener (the desktop app sets this)
    --loopback-only     listen on this computer only, whatever daemon.json says
                        (what `burrata-cli start` uses)
    --server-library    take a library that does not say whose it is as this
                        server's own (never for the Burrata app's library)
    --remote-manage     let manage/admin device tokens call manage tools for this
                        run (like remoteManage in daemon.json) and turn the
                        manage permission switch on; `manage enable` persists it
    --no-playback       do not construct the native playback engine
    --no-speakers       never open an audio output on this machine: no playback
                        engine is built, and play/queue/seek tools answer
                        UNSUPPORTED (use a browser or app as the player)
    --shutdown-on-stdin-eof
                        stop gracefully when the launching process closes stdin
    --quit-when-idle SECONDS
                        quit after this long with nothing playing, no download
                        running and no request; `burrata-cli stop` may also ask
                        it to quit (what `burrata-cli start` uses)
    --secrets-file PATH keep connector credentials (Lidarr, Jellyfin, slskd, ...)
                        in this encrypted owner-only file (key in PATH.key)
                        instead of the OS keyring. Without it the daemon uses
                        the OS keyring when it works and otherwise
                        DATA_DIR/secrets/credentials.enc automatically.
    --web-ui DIR        serve the built web UI (the `dist` directory) at `/`
                        on every listener; default: a `web` or `dist` directory
                        next to the executable, when it has an index.html
    -h, --help          print this help
    -V, --version       print the version

Browser HTTPS (see `tls status`): the daemon picks, in order, your own
certificate (tlsCert/tlsKey), your own domain via Let's Encrypt (domain +
dnsProvider \"cloudflare\" + `tls set-dns-token`; acmeStaging, acmeEmail),
Tailscale, then a built-in CA that browsers trust once (/v1/web/ca.crt).
allowPlainHttp (testing only) adds a loopback-only HTTP listener on plainHttpPort
(default: listen port + 1). Burrata apps keep pinning the fingerprint.

DATA_DIR/daemon.json (optional): {\"listen\": \"0.0.0.0:8787\",
\"remoteManage\": false, \"tlsSans\": [\"nas.lan\"]}. A non-loopback listen there counts as --allow-network;
remoteManage (default false; `manage enable` or --remote-manage on the server) lets manage/admin device tokens call manage tools
and admin tokens run two-step deletions. Catastrophic actions are never remote.

The API is the desktop app's automation API (/v1/tools, /v1/commands,
/v1/call, /v1/events, /v1/events/ws and the /automation/* aliases). Use
`burrata-cli --data-dir DIR ...` against the discovery file in DIR.
Commands that need the desktop window answer UNSUPPORTED.
";

enum Parsed {
    Run {
        config: DaemonConfig,
        shutdown_on_stdin_eof: bool,
        quit_when_idle: Option<Duration>,
    },
    Token(PathBuf, Vec<String>),
    Fingerprint(PathBuf),
    Web(PathBuf, String, Vec<String>),
    Tls(PathBuf, Vec<String>),
    Manage(PathBuf, Vec<String>),
    Exit(ExitCode),
}

fn parse(args: impl Iterator<Item = String>) -> Result<Parsed, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut listen: Option<SocketAddr> = None;
    let mut tls_sans: Vec<String> = Vec::new();
    let mut allow_network = false;
    let mut start_playback = true;
    let mut speakers = true;
    let mut remote_manage = false;
    let mut window_access = false;
    let mut web_ui: Option<PathBuf> = None;
    let mut secrets_file: Option<PathBuf> = None;
    let mut shutdown_on_stdin_eof = false;
    let mut quit_when_idle = None;
    let mut server_library = false;
    let mut loopback_only = false;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(Parsed::Exit(ExitCode::SUCCESS));
            }
            "-V" | "--version" => {
                let info = crate::version::server_info();
                println!("burrata-daemon {} ({})", info.app_version, info.build_id);
                return Ok(Parsed::Exit(ExitCode::SUCCESS));
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(
                    args.next().ok_or("--data-dir needs a value")?,
                ))
            }
            "--listen" => {
                listen = Some(
                    args.next()
                        .ok_or("--listen needs a value")?
                        .parse()
                        .map_err(|_| "--listen must be an address like 127.0.0.1:8787")?,
                )
            }
            "--allow-network" => allow_network = true,
            "--tls-san" => tls_sans.push(args.next().ok_or("--tls-san needs a value")?),
            "--no-playback" => start_playback = false,
            "--no-speakers" => speakers = false,
            "--shutdown-on-stdin-eof" => shutdown_on_stdin_eof = true,
            "--remote-manage" => remote_manage = true,
            "--window-access" => window_access = true,
            "--server-library" => server_library = true,
            "--loopback-only" => loopback_only = true,
            "--quit-when-idle" => {
                let seconds: u64 = args
                    .next()
                    .and_then(|text| text.parse().ok())
                    .filter(|seconds| *seconds > 0)
                    .ok_or("--quit-when-idle needs a number of seconds")?;
                quit_when_idle = Some(Duration::from_secs(seconds));
            }
            "--secrets-file" => {
                secrets_file = Some(PathBuf::from(
                    args.next().ok_or("--secrets-file needs a value")?,
                ))
            }
            "--web-ui" => {
                web_ui = Some(PathBuf::from(args.next().ok_or("--web-ui needs a value")?))
            }
            "pair" | "guest" => {
                let data_dir = data_dir
                    .or_else(default_data_dir)
                    .ok_or("cannot determine a data directory; pass --data-dir")?;
                return Ok(Parsed::Web(data_dir, arg, args.collect()));
            }
            "manage" => {
                let data_dir = data_dir
                    .or_else(default_data_dir)
                    .ok_or("cannot determine a data directory; pass --data-dir")?;
                return Ok(Parsed::Manage(data_dir, args.collect()));
            }
            "tls" => {
                let data_dir = data_dir
                    .or_else(default_data_dir)
                    .ok_or("cannot determine a data directory; pass --data-dir")?;
                return Ok(Parsed::Tls(data_dir, args.collect()));
            }
            "fingerprint" => {
                let data_dir = data_dir
                    .or_else(default_data_dir)
                    .ok_or("cannot determine a data directory; pass --data-dir")?;
                return Ok(Parsed::Fingerprint(data_dir));
            }
            "token" => {
                let data_dir = data_dir
                    .or_else(default_data_dir)
                    .ok_or("cannot determine a data directory; pass --data-dir")?;
                return Ok(Parsed::Token(data_dir, args.collect()));
            }
            other => return Err(format!("unknown argument {other:?} (see --help)")),
        }
    }
    let data_dir = data_dir
        .or_else(default_data_dir)
        .ok_or("cannot determine a data directory; pass --data-dir")?;
    let file = FileConfig::load(&data_dir)?;
    let file_listen: Option<SocketAddr> = file
        .listen
        .as_deref()
        .map(|text| {
            text.parse()
                .map_err(|_| "listen in daemon.json must be an address like 0.0.0.0:8787")
        })
        .transpose()?;
    let mut config = DaemonConfig::new(data_dir);
    // The command line wins; a non-loopback listen from the config file is
    // the operator's consent to serve the network.
    config.listen = listen
        .or(file_listen)
        .unwrap_or_else(|| DEFAULT_LISTEN.parse().expect("default listen"));
    config.allow_network = allow_network || (listen.is_none() && file_listen.is_some());
    // Owner devices manage by default; `onlyLocalChanges` is the lock. The old
    // `remoteManage` key and `--remote-manage` are still accepted.
    config.remote_manage = file.owners_may_manage() || remote_manage;
    config.window_access = window_access;
    // Where the server is visible from (Tailscale, local network) decides the addresses it
    // listens on, whatever `--listen` or `listen` named; the port is theirs.
    {
        use crate::visibility;
        let port = match config.listen.port() {
            0 => visibility::DEFAULT_PORT,
            port => port,
        };
        // Only a Tailscale listener has to wait for the address; otherwise it is only shown,
        // and start-up does not wait for it.
        let tailscale_ip = if loopback_only || file.disable_tailscale {
            None
        } else if file.visible_on.is_some_and(|visible| visible.tailscale) {
            crate::tailscale::own_ipv4_to_bind_blocking()
        } else {
            crate::tailscale::find_ipv4_later();
            None
        };
        let lan_ip = visibility::local_network_ip();
        config.visibility = visibility::Running {
            tailscale_ip,
            lan_ip,
            port,
            ..Default::default()
        };
        let binds = visibility::resolve(
            file.visible_on.unwrap_or(visibility::VisibleOn {
                tailscale: false,
                local_network: false,
            }),
            file.guest_http,
            port,
            tailscale_ip,
            lan_ip,
        );
        if file.visible_on.is_some() {
            match binds.https.split_first() {
                Some((first, rest)) => {
                    config.listen = *first;
                    config.extra_listen = rest.to_vec();
                    config.allow_network = true;
                    tls_sans.extend(binds.https.iter().map(|a| a.ip().to_string()));
                }
                None => {
                    config.listen = DEFAULT_LISTEN.parse().expect("default listen");
                    config.allow_network = false;
                }
            }
        }
        config.guest_http = binds.guest;
        config.allow_ordinary_lan_guests = file
            .guest_http
            .is_some_and(|guest| guest.enabled && guest.allow_ordinary_guests);
    }
    // A device of the same Tailscale account may pair without a code (never when switched off).
    if !file.disable_tailnet_pairing && !file.disable_tailscale {
        config.tailnet_identity = Some(std::sync::Arc::new(crate::tailscale::TailscaleCli));
    }
    let chain = file.chain();
    tls_sans.extend(file.tls_sans);
    config.tls_sans = tls_sans;
    config.start_playback = start_playback;
    config.speakers = speakers && file.speakers;
    config.chain = chain;
    config.secrets_file = secrets_file.or_else(|| file.secrets_file.map(PathBuf::from));
    config.web_ui = web_ui.or_else(|| file.web_ui.map(PathBuf::from));
    config.quit_on_request = quit_when_idle.is_some();
    config.server_library_claimed = server_library;
    if loopback_only {
        keep_to_this_computer(&mut config, listen);
    }
    Ok(Parsed::Run {
        config,
        shutdown_on_stdin_eof,
        quit_when_idle,
    })
}

/// `--loopback-only`: one listener on this computer, whatever daemon.json says. No HTTPS,
/// guest or plain-HTTP listener and no pairing over the tailnet.
fn keep_to_this_computer(config: &mut DaemonConfig, listen: Option<SocketAddr>) {
    config.listen = listen
        .filter(|address| address.ip().is_loopback())
        .unwrap_or_else(|| DEFAULT_LISTEN.parse().expect("default listen"));
    config.allow_network = false;
    config.extra_listen.clear();
    config.guest_http = None;
    config.allow_ordinary_lan_guests = false;
    config.tailnet_identity = None;
}

async fn termination() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// Resolve when a daemon started with `--quit-when-idle` should go: asked to, or unused.
async fn no_longer_wanted(daemon: &crate::RunningDaemon, quiet: Option<Duration>) {
    let Some(quiet) = quiet else {
        return std::future::pending().await;
    };
    // One time of last activity: the quiet period runs from it, once.
    crate::quit::note_activity();
    let every = (quiet / 4).min(crate::window_life::CHECK);
    let mut check = tokio::time::interval(every);
    let mut departure = Default::default();
    loop {
        tokio::select! {
            _ = daemon.quit.notified() => return,
            _ = check.tick() => {
                match daemon.window_ends_it(&mut departure).await {
                    Some(true) => return,
                    Some(false) => continue,
                    None => {}
                }
                if daemon.busy() {
                    crate::quit::note_activity();
                } else if !crate::quit::active_within(quiet) {
                    return;
                }
            }
        }
    }
}

/// Only an owned launch opts into watching stdin. The detached thread avoids
/// keeping the Tokio runtime alive if the daemon receives SIGTERM first.
async fn stdin_eof(enabled: bool) {
    if !enabled {
        return std::future::pending().await;
    }
    let (notify, closed) = tokio::sync::oneshot::channel();
    if std::thread::Builder::new()
        .name("daemon-stdin-eof".into())
        .spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            let _ = notify.send(());
        })
        .is_ok()
    {
        let _ = closed.await;
    }
}

/// What a host adds to a running player, dropped before the player stops.
pub type Attach = fn(&crate::RunningDaemon) -> Box<dyn std::any::Any>;

/// Run with the arguments after the program's name, until asked to stop.
pub fn run(args: Vec<String>) -> ExitCode {
    run_in_program(args, Program::default())
}

/// What the desktop program has and the plain server program does not.
#[derive(Default)]
pub struct Program {
    /// The web interface built into it.
    pub web_assets: Option<std::sync::Arc<dyn crate::web::UiAssets>>,
    /// See [`crate::DaemonConfig::monochrome_relay`].
    pub monochrome_relay: Option<
        std::sync::Arc<dyn burrata_providers::monochrome_playback::MonochromeResourceRegistrar>,
    >,
    /// What it adds to a running player.
    pub attach: Option<Attach>,
}

/// [`run`] inside such a program.
pub fn run_in_program(args: Vec<String>, program: Program) -> ExitCode {
    // glibc keeps one malloc arena (64-128 MB resident each) per busy thread; with dozens of
    // tokio, blocking and decoder threads that fragments into 1-2 GB of resident-but-free memory.
    // Capping the arenas keeps the heap compact.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    run_with_runtime(args, program)
}

#[tokio::main]
async fn run_with_runtime(args: Vec<String>, program: Program) -> ExitCode {
    let (config, shutdown_on_stdin_eof, quit_when_idle) = match parse(args.into_iter()) {
        Ok(Parsed::Run {
            config,
            shutdown_on_stdin_eof,
            quit_when_idle,
        }) => (config, shutdown_on_stdin_eof, quit_when_idle),
        Ok(Parsed::Exit(code)) => return code,
        Ok(Parsed::Fingerprint(data_dir)) => {
            return match crate::tls::read_fingerprint(&data_dir) {
                Ok(fingerprint) => {
                    println!("SHA256:{fingerprint}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("burrata-daemon: {message}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(Parsed::Manage(data_dir, args)) => {
            return match crate::admin::run_manage_command(&data_dir, &args) {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("burrata-daemon: {message}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(Parsed::Tls(data_dir, args)) => {
            return match crate::admin::run_tls_command(&data_dir, &args, &mut std::io::stdin()) {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("burrata-daemon: {message}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(Parsed::Web(data_dir, command, args)) => {
            return match crate::admin::run_web_command(&data_dir, &command, &args) {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("burrata-daemon: {message}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(Parsed::Token(data_dir, args)) => {
            return match crate::admin::run_token_command(&data_dir, &args) {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("burrata-daemon: {message}");
                    ExitCode::FAILURE
                }
            };
        }
        Err(message) => {
            eprintln!("burrata-daemon: {message}");
            return ExitCode::from(2);
        }
    };
    let mut config = config;
    config.web_assets = program.web_assets;
    config.monochrome_relay = program.monochrome_relay;
    burrata_providers::tools::bind_tools_to_daemon();
    burrata_core::rt::set_handle(tokio::runtime::Handle::current());
    let mut daemon = match start(config).await {
        Ok(daemon) => daemon,
        Err(message) => {
            eprintln!("burrata-daemon: {message}");
            return ExitCode::FAILURE;
        }
    };
    daemon.start_desktop_duties();
    eprintln!(
        "burrata-daemon listening on http://{} (loopback; data dir {})",
        daemon.addr,
        daemon.data_dir.display()
    );
    if let (Some(addr), Some(fingerprint)) = (daemon.network_addr, &daemon.tls_fingerprint) {
        eprintln!("burrata-daemon serving https://{addr} to the network (device tokens only)");
        eprintln!("burrata-daemon TLS certificate fingerprint (pin this in clients):");
        eprintln!("SHA256:{fingerprint}");
    }
    if let Some(addr) = daemon.plain_http_addr {
        eprintln!(
            "burrata-daemon WARNING: plain HTTP is enabled on http://{addr} (loopback only, testing); tokens and pairing codes are not encrypted"
        );
    }
    if daemon.web.ui_dir.is_some() {
        eprintln!("burrata-daemon serving the web UI; run `burrata-daemon pair` to pair a browser");
    }
    // First start with nobody paired yet: the journal carries a one-time setup code, so the
    // first owner can sign in from the web page without a terminal on the machine.
    if daemon.network_addr.is_some() && daemon.devices.list().map(|d| d.is_empty()).unwrap_or(false)
    {
        let (code, ttl) = daemon.web.invites.issue(
            crate::web::Role::Owner,
            std::time::Duration::from_secs(30 * 60),
            false,
        );
        eprintln!(
            "burrata-daemon: no owner yet. One-time setup code {} (valid {} minutes): open this server's page and enter it, or run `burrata-daemon pair` for a link.",
            crate::web::display_code(&code),
            ttl.as_secs() / 60
        );
    }
    let attached = program.attach.map(|attach| attach(&daemon));
    let restart = daemon.restart.clone();
    let restarting = tokio::select! {
        _ = termination() => false,
        _ = stdin_eof(shutdown_on_stdin_eof) => false,
        _ = no_longer_wanted(&daemon, quit_when_idle) => false,
        _ = restart.wait() => true,
    };
    drop(attached);
    if restarting {
        eprintln!("burrata-daemon: restarting to apply a restored backup (exit status 75)");
    } else {
        eprintln!("burrata-daemon: shutting down");
    }
    if !daemon.shutdown().await {
        // Returning would wait for the worker; ending the process releases the profile
        // together with it.
        std::process::exit(if restarting {
            crate::backups::RESTART_EXIT_CODE.into()
        } else {
            0
        });
    }
    if restarting {
        ExitCode::from(crate::backups::RESTART_EXIT_CODE)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::*;

    #[test]
    fn a_background_start_never_opens_to_the_network() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("daemon.json"),
            br#"{"listen":"0.0.0.0:8787","visibleOn":{"localNetwork":true},"guestHttp":{"enabled":true,"allowOrdinaryGuests":true}}"#,
        )
        .unwrap();
        let data_dir = dir.path().to_string_lossy().into_owned();
        let args = ["--data-dir", data_dir.as_str(), "--listen", "127.0.0.1:0"];
        let args = args
            .into_iter()
            .chain(["--loopback-only"])
            .map(String::from);
        let Ok(Parsed::Run { config, .. }) = parse(args) else {
            panic!("did not parse");
        };
        assert_eq!(config.listen, "127.0.0.1:0".parse().unwrap());
        assert!(!config.allow_network && !config.allow_ordinary_lan_guests);
        assert!(config.extra_listen.is_empty());
        assert!(config.guest_http.is_none() && config.tailnet_identity.is_none());
    }
}
