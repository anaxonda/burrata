//! Burrata Android shell. Standalone mode: the real Burrata service stack runs
//! in this process as the embedded daemon on loopback, and the WebView shows the
//! shared Svelte UI served by it (the same "web mode" the browser uses), so the
//! app gets every tool the desktop/daemon has without per-command glue.
//! Debug builds also run the A1b diagnostics.

mod diag;
mod network;
mod provider_login;
mod storage;

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(3)
            .thread_name("burrata-rt")
            .build()
            .expect("tokio runtime")
    })
}

#[cfg(debug_assertions)]
#[tauri::command]
async fn run_a1b() -> Result<String, String> {
    Ok(diag::run_all().await.to_string())
}

#[cfg(debug_assertions)]
#[tauri::command]
fn read_a1b() -> Result<String, String> {
    std::fs::read_to_string(diag::files_dir().join("a1b.json")).map_err(|e| e.to_string())
}

/// Write the packaged web UI (Tauri's embedded `dist`) to `ui_dir` for the daemon to serve.
fn extract_ui(app: &tauri::AppHandle, ui_dir: &std::path::Path) -> Result<usize, String> {
    let _ = std::fs::remove_dir_all(ui_dir);
    let resolver = app.asset_resolver();
    let paths: Vec<String> = resolver.iter().map(|(p, _)| p.to_string()).collect();
    let mut n = 0;
    for path in paths {
        let Some(asset) = resolver.get(path.clone()) else {
            continue;
        };
        let rel = path.trim_start_matches('/');
        if rel.is_empty() || rel.split('/').any(|c| c == "..") {
            continue;
        }
        let dest = ui_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&dest, &asset.bytes).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

/// Everything that must exist once per process: the UI files, managed yt-dlp and the daemon with its engine.
async fn start_daemon(
    app: &tauri::AppHandle,
    files: &std::path::Path,
    ui_dir: PathBuf,
) -> Result<Running, String> {
    let files = files.to_path_buf();

    let n = extract_ui(app, &ui_dir)?;
    log(&format!("ui extracted: {n} files"));

    // Managed yt-dlp (Python zipapp via the shipped launcher): registered before the daemon so
    // acquisition finds it; kept current without an app release.
    let native = std::env::var_os("BURRATA_NATIVE_LIB_DIR")
        .map(PathBuf::from)
        .unwrap_or_default();
    let ytdlp = burrata_providers::android_ytdlp::AndroidYtdlp::new(&files, &native);
    if cfg!(debug_assertions) {
        std::env::set_var("BURRATA_ROUTE_LOG", "1");
        // Debug builds only: `files/debug-env` (KEY=VALUE lines, BURRATA_* keys) lets a test switch a
        // route off, e.g. BURRATA_DIRECT_YOUTUBE=0 to force the yt-dlp fallback. Never read in release.
        if let Ok(text) = std::fs::read_to_string(files.join("debug-env")) {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    if k.starts_with("BURRATA_") && !k.contains("TOKEN") && !k.contains("KEY") {
                        std::env::set_var(k.trim(), v.trim());
                    }
                }
            }
        }
    }
    #[cfg(all(target_os = "android", debug_assertions))]
    if std::env::var("BURRATA_SYNC_IO_DIAG").as_deref() == Ok("1") {
        burrata_service::device_sync::enable_android_sync_io(|phase, elapsed_us, rchar, syscr| {
            log::info!("[burrata-sync-io] phase={phase} elapsed_us={elapsed_us} rchar={rchar} syscr={syscr}");
        });
    }
    // One CA bundle for every child process (yt-dlp's Python and ffmpeg's OpenSSL both read it).
    match ytdlp.ensure_ca_bundle() {
        Ok(n) => {
            log(&format!("CA bundle: {n} certificates"));
            std::env::set_var("SSL_CERT_FILE", files.join("youtube-support/cacert.pem"));
        }
        Err(e) => log(&format!("CA bundle unavailable: {e}")),
    }
    burrata_providers::managed_youtube::initialize_global(ytdlp.clone())?;
    let support_host: Arc<dyn burrata_service::YouTubeSupportHost> =
        Arc::new(burrata_service::android_youtube_host::AndroidYouTubeSupport::new(ytdlp.clone()));
    network::spawn_monitor();
    tokio::spawn(async move {
        match ytdlp.health_check().await {
            Ok(v) => log(&format!("yt-dlp active: {v}")),
            Err(e) => log(&format!("yt-dlp health: {e}")),
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .expect("client");
        loop {
            if ytdlp.auto_update() {
                match ytdlp.update_and_note(&client).await {
                    Ok(Some(v)) => log(&format!("yt-dlp updated to {v}")),
                    Ok(None) => log("yt-dlp is current"),
                    Err(e) => log(&format!("yt-dlp update: {e}")),
                }
            }
            tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
        }
    });

    let mut config = burrata_daemon::DaemonConfig::new(files.join("data"));
    config.credentials = Some(
        burrata_daemon::credential_keystore::ExternalKeyCredentialStore::new(
            &files,
            &files.join("data"),
            &std::path::PathBuf::from(
                std::env::var("BURRATA_SECRETS_DIR")
                    .unwrap_or_else(|_| files.join("no_backup").to_string_lossy().into_owned()),
            ),
            std::env::var("BURRATA_CREDENTIAL_KEY").ok().as_deref(),
        ),
    );
    // The key must not outlive its use: child processes (yt-dlp, ffmpeg) never see it.
    std::env::remove_var("BURRATA_CREDENTIAL_KEY");
    // Spotify and YouTube sign-in: the WebView window below, kept by the shared SessionKeeper.
    config.login_surface = Some(Arc::new(provider_login::AndroidLoginSurface));
    config.credential_storage_label = Some("android-keystore");
    config.direct_youtube_streams = true;
    config.youtube_support_host = Some(support_host);
    config.own_device_label = Some("This phone".into());
    // Shown on the other device when pairing for sync ("Android phone").
    config.sync_name = Some("Android phone".into());
    config.default_music_directory = Some(diag::files_dir().join("Music"));
    // Finished downloads are moved into the public Download/Burrata folder (MediaStore).
    config.storage_exporter = Some(Arc::new(storage::MediaStoreExporter));
    // Music folders granted through the folder picker (listed through the Storage Access Framework).
    burrata_service::saf_library::set_host(Arc::new(storage::SafLibraryBridge));
    // The only web owner is this app (loopback listener, in-process pairing): it manages its own
    // device. Devices paired over the network never manage it (the share listener has its own policy).
    config.remote_manage = true;
    config.share_toggle = true;
    // A fixed loopback port: `scripts/dev/android-run forward` / `dev` reach it over adb, and the Burrata
    // browser companion in Firefox for Android links to it (127.0.0.1:7438, paired with a one-time code).
    // When another app holds the port, fall back to an ephemeral one (the companion then needs that port).
    let preferred: std::net::SocketAddr = "127.0.0.1:7438".parse().expect("listen address");
    if std::net::TcpListener::bind(preferred).is_ok() {
        config.listen = preferred;
    }
    config.web_ui = Some(ui_dir);
    // Native engine (rodio -> cpal -> AAudio) in this process; the UI starts on these "speakers".
    config.start_playback = true;
    config.speakers = true;
    let daemon = burrata_daemon::start(config).await?;
    let addr = daemon.addr;
    let web = daemon.web.clone();
    log(&format!("daemon on {addr}"));
    // A later activity of this process (reopened after a swipe from recents) shows the UI without a new
    // event loop: it reads where the daemon listens from here.
    let _ = std::fs::write(files.join("daemon-addr"), addr.to_string());
    // A restored backup is staged and applied by the next start: once the restore worker asks for a restart, relaunch the app.
    let restart = daemon.restart.clone();
    tokio::spawn(async move {
        restart.wait().await;
        log("a restored backup is staged: restarting the app to apply it");
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        #[cfg(target_os = "android")]
        if let Err(e) = storage::call_class(
            "org.burrata.discovery.AppRestart",
            "restart",
            "(Landroid/content/Context;)Ljava/lang/String;",
            &[],
        ) {
            log(&format!("restart failed: {e}"));
        }
    });
    // Keep the daemon alive for the life of the process.
    std::mem::forget(daemon);
    Ok(Running { addr, web })
}

/// The running daemon of this process. The process outlives the activity (playback continues after the app is
/// swiped away from recents), so a new activity attaches a new window to it instead of starting a second daemon.
struct Running {
    addr: std::net::SocketAddr,
    web: Arc<burrata_daemon::web::Web>,
}
static DAEMON: tokio::sync::OnceCell<Running> = tokio::sync::OnceCell::const_new();

/// Start the embedded daemon, then open the main window on its loopback address.
async fn start_embedded(app: tauri::AppHandle) -> Result<(), String> {
    let files = diag::files_dir();
    let ui_dir: PathBuf = files.join("ui");
    let running = DAEMON
        .get_or_try_init(|| start_daemon(&app, &files, ui_dir.clone()))
        .await?;
    let addr = running.addr;
    let web = running.web.clone();
    // One-time owner code; the page redeems it synchronously before the UI boots.
    let (code, _) = web.invites.issue(
        burrata_daemon::web::Role::Embedded,
        Duration::from_secs(300),
        false,
    );
    // Debug only: `scripts/dev/android-run dev` writes a Vite dev-server URL here for UI hot-reload.
    let dev_url = cfg!(debug_assertions)
        .then(|| std::fs::read_to_string(files.join("dev-ui-url")).ok())
        .flatten()
        .map(|u| u.trim().to_string())
        .filter(|u| u.starts_with("http://127.0.0.1:"));
    let dev_origin = dev_url
        .as_deref()
        .and_then(|u| u.parse::<tauri::Url>().ok())
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    let script = format!(
        r#"(function () {{
  try {{
    if (location.origin !== "http://{addr}" && location.origin !== "{dev_origin}") return;
    window.__BURRATA_NATIVE_OUTPUT__ = true;
    var s = new XMLHttpRequest(); s.open("GET", "/v1/web/session", false); s.send();
    // An older session (paired before this app managed itself) lacks the manage tier: pair again.
    if (s.status === 200 && JSON.parse(s.responseText).tier === "manage" && JSON.parse(s.responseText).embedded === true) return;
    var p = new XMLHttpRequest(); p.open("POST", "/v1/web/pair", false);
    p.setRequestHeader("content-type", "application/json"); p.setRequestHeader("x-burrata-request", "1");
    p.send(JSON.stringify({{ code: "{code}", name: "Android app" }}));
    if (p.status !== 200) {{ window.__BURRATA_PAIR_ERROR__ = "pairing refused (" + p.status + ")"; console.error(window.__BURRATA_PAIR_ERROR__); }}
  }} catch (e) {{ window.__BURRATA_PAIR_ERROR__ = String(e); }}
}})();"#
    );
    let url: tauri::Url = dev_url
        .unwrap_or_else(|| format!("http://{addr}/"))
        .parse()
        .map_err(|e: url::ParseError| e.to_string())?;
    let handle = app.clone();
    let allowed: Vec<String> = vec![format!("http://{addr}"), dev_origin.clone()];
    let allowed_nav = allowed.clone();
    app.run_on_main_thread(move || {
        let built = WebviewWindowBuilder::new(&handle, "main", WebviewUrl::External(url))
            .initialization_script(&script)
            // Only the daemon's own origin (or the debug dev server) may be shown in this window:
            // anything else is refused (links to other sites must open outside the app).
            .on_navigation({
                let allowed_nav = allowed_nav.clone();
                let remote_file = files.join("remote-origin");
                move |target| {
                    let origin = target.origin().ascii_serialization();
                    target.scheme() == "about"
                        || allowed_nav.iter().any(|o| origin == *o)
                        // Remote client mode: the activity records the one https server the user paired.
                        || (target.scheme() == "https"
                            && std::fs::read_to_string(&remote_file).is_ok_and(|saved| saved.trim() == origin))
                }
            })
            // Session lost (cleared storage, expiry) while the process lives: the start-up code is
            // single-use, so issue a fresh one for this document and re-pair once, then reload.
            .on_page_load(move |window, payload| {
                if !matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    return;
                }
                if !allowed.iter().any(|o| payload.url().origin().ascii_serialization() == *o) {
                    return;
                }
                let (fresh, _) = web.invites.issue(burrata_daemon::web::Role::Embedded, Duration::from_secs(60), false);
                let page_origin = payload.url().origin().ascii_serialization();
                let _ = window.eval(format!(
                    r#"(function () {{
  try {{
    // Bind to the exact document that finished loading: top frame, same origin.
    if (window.top !== window || location.origin !== "{page_origin}") return;
    var s = new XMLHttpRequest(); s.open("GET", "/v1/web/session", false); s.send();
    if (s.status === 200 && JSON.parse(s.responseText).tier === "manage" && JSON.parse(s.responseText).embedded === true) {{ sessionStorage.removeItem("burrata-repair"); return; }}
    if (sessionStorage.getItem("burrata-repair") === "1") return;
    sessionStorage.setItem("burrata-repair", "1");
    var p = new XMLHttpRequest(); p.open("POST", "/v1/web/pair", false);
    p.setRequestHeader("content-type", "application/json"); p.setRequestHeader("x-burrata-request", "1");
    p.send(JSON.stringify({{ code: "{fresh}", name: "Android app" }}));
    if (p.status === 200) location.reload(); else window.__BURRATA_PAIR_ERROR__ = "re-pair refused (" + p.status + ")";
  }} catch (e) {{ window.__BURRATA_PAIR_ERROR__ = String(e); }}
}})();"#
                ));
            })
            .build();
        if let Err(e) = built {
            log(&format!("window error: {e}"));
        }
    })
    .map_err(|e| e.to_string())
}

pub(crate) fn log_line(line: &str) {
    log(line)
}

fn log(line: &str) {
    #[cfg(target_os = "android")]
    log::info!("{line}");
    #[cfg(not(target_os = "android"))]
    eprintln!("{line}");
}

/// Burrata's own crates log at INFO; every dependency only at WARN (the stream cache alone writes a line
/// per 4 KB chunk at INFO, which costs CPU and battery while a track streams).
#[cfg(target_os = "android")]
fn log_filter() -> android_logger::Filter {
    let mut filter = android_logger::FilterBuilder::new();
    filter.filter_level(log::LevelFilter::Warn);
    for module in BURRATA_LOG_MODULES {
        filter.filter_module(module, log::LevelFilter::Info);
    }
    filter.build()
}

/// The workspace crates that keep INFO logging.
#[cfg(any(target_os = "android", test))]
const BURRATA_LOG_MODULES: &[&str] = &[
    "burrata_android",
    "burrata_core",
    "burrata_daemon",
    "burrata_engine",
    "burrata_keyfinder_sys",
    "burrata_providers",
    "burrata_remote",
    "burrata_service",
    "burrata_store",
];

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if std::env::var_os("BURRATA_FILES_DIR").is_none() {
        eprintln!("burrata-android: BURRATA_FILES_DIR is not set; this shell only runs inside the Android app");
        return;
    }
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_filter(log_filter())
            .with_tag("burrata"),
    );
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            #[cfg(debug_assertions)]
            run_a1b,
            #[cfg(debug_assertions)]
            read_a1b
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            runtime().spawn(async move {
                if let Err(e) = start_embedded(handle).await {
                    log(&format!("embedded daemon failed: {e}"));
                    let _ = std::fs::write(diag::files_dir().join("startup-error.txt"), e);
                }
            });
            // Diagnostics (a tone, network probes) run only when asked for: debug builds with this marker file.
            if cfg!(debug_assertions) && diag::files_dir().join("run-diagnostics").exists() {
                runtime().spawn(async {
                    let _ = diag::run_all().await;
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Burrata")
        .run(|_app, event| {
            // The activity is gone (swiped away from recents, or finished). The event loop is about to call
            // `std::process::exit`, whose C++ static destructors crash (SIGSEGV on a destroyed mutex) while the
            // audio, daemon and child-process threads still run, and exiting would also stop playback. Keep this
            // thread parked instead: the foreground playback service keeps the process alive and a new activity
            // starts a new event loop that attaches to the same daemon. The service ends the process itself
            // when it stops with no activity.
            match event {
                tauri::RunEvent::ExitRequested { api, .. } => api.prevent_exit(),
                tauri::RunEvent::Exit =>
                {
                    #[cfg(target_os = "android")]
                    loop {
                        std::thread::park();
                    }
                }
                _ => {}
            }
        });
}
