use burrata_daemon::{default_data_dir, start, DaemonConfig, DEFAULT_LISTEN};
use std::{net::SocketAddr, path::PathBuf, process::ExitCode};

const HELP: &str = "burrata-daemon: headless Burrata automation server

USAGE:
    burrata-daemon [OPTIONS]
    burrata-daemon [--data-dir DIR] token create|list|revoke ...   (device tokens)

OPTIONS:
    --data-dir DIR      daemon data directory (store, history, discovery files).
                        Default: a daemon-specific directory (org.burrata.daemon
                        under the user data dir), never the desktop app's.
    --listen ADDR       address to serve on (default 127.0.0.1:0, an ephemeral
                        loopback port; the port is written to automation.json)
    --allow-network     accept a non-loopback --listen address (no TLS or
                        pairing yet: only the two bearer tokens protect it)
    --no-playback       do not construct the native playback engine
    -h, --help          print this help
    -V, --version       print the version

The API is the desktop app's automation API (/v1/tools, /v1/commands,
/v1/call, /v1/events, /v1/events/ws and the /automation/* aliases). Use
`burrata-cli --data-dir DIR ...` against the discovery file in DIR.
Commands that need the desktop window answer UNSUPPORTED.
";

enum Parsed {
    Run(DaemonConfig),
    Token(PathBuf, Vec<String>),
    Exit(ExitCode),
}

fn parse(args: impl Iterator<Item = String>) -> Result<Parsed, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut listen: SocketAddr = DEFAULT_LISTEN.parse().expect("default listen");
    let mut allow_network = false;
    let mut start_playback = true;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(Parsed::Exit(ExitCode::SUCCESS));
            }
            "-V" | "--version" => {
                println!("burrata-daemon {}", env!("CARGO_PKG_VERSION"));
                return Ok(Parsed::Exit(ExitCode::SUCCESS));
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(
                    args.next().ok_or("--data-dir needs a value")?,
                ))
            }
            "--listen" => {
                listen = args
                    .next()
                    .ok_or("--listen needs a value")?
                    .parse()
                    .map_err(|_| "--listen must be an address like 127.0.0.1:8787")?
            }
            "--allow-network" => allow_network = true,
            "--no-playback" => start_playback = false,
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
    let mut config = DaemonConfig::new(data_dir);
    config.listen = listen;
    config.allow_network = allow_network;
    config.start_playback = start_playback;
    Ok(Parsed::Run(config))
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

#[tokio::main]
async fn main() -> ExitCode {
    let config = match parse(std::env::args().skip(1)) {
        Ok(Parsed::Run(config)) => config,
        Ok(Parsed::Exit(code)) => return code,
        Ok(Parsed::Token(data_dir, args)) => {
            return match burrata_daemon::admin::run_token_command(&data_dir, &args) {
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
    burrata_core::rt::set_handle(tokio::runtime::Handle::current());
    let daemon = match start(config).await {
        Ok(daemon) => daemon,
        Err(message) => {
            eprintln!("burrata-daemon: {message}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!(
        "burrata-daemon listening on http://{} (data dir {})",
        daemon.addr,
        daemon.data_dir.display()
    );
    termination().await;
    eprintln!("burrata-daemon: shutting down");
    daemon.shutdown().await;
    ExitCode::SUCCESS
}
