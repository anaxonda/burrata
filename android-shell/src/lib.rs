//! Burrata Android shell. Standalone mode: the real Burrata service stack runs
//! in this process as the embedded daemon on loopback, and the WebView shows the
//! shared Svelte UI served by it (the same "web mode" the browser uses), so the
//! app gets every tool the desktop/daemon has without per-command glue.
//! Debug builds also run the A1b diagnostics.

mod diag;

use std::{path::PathBuf, sync::OnceLock, time::Duration};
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

#[tauri::command]
async fn run_a1b() -> Result<String, String> {
    Ok(diag::run_all().await.to_string())
}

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
        let Some(asset) = resolver.get(path.clone()) else { continue };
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

/// Start the embedded daemon, then open the main window on its loopback address.
async fn start_embedded(app: tauri::AppHandle) -> Result<(), String> {
    let files = diag::files_dir();
    let ui_dir: PathBuf = files.join("ui");
    let n = extract_ui(&app, &ui_dir)?;
    log(&format!("ui extracted: {n} files"));

    let mut config = burrata_daemon::DaemonConfig::new(files.join("data"));
    config.web_ui = Some(ui_dir);
    // Playback is in the WebView (web player) for now; the native engine comes with the foreground service.
    config.start_playback = false;
    config.speakers = false;
    let daemon = burrata_daemon::start(config).await?;
    let addr = daemon.addr;
    // One-time owner code; the page redeems it synchronously before the UI boots.
    let (code, _) = daemon
        .web
        .invites
        .issue(burrata_daemon::web::Role::Owner, Duration::from_secs(300), false);
    log(&format!("daemon on {addr}"));
    // Keep the daemon alive for the life of the process.
    std::mem::forget(daemon);

    let script = format!(
        r#"(function () {{
  try {{
    var s = new XMLHttpRequest(); s.open("GET", "/v1/web/session", false); s.send();
    if (s.status === 200) return;
    var p = new XMLHttpRequest(); p.open("POST", "/v1/web/pair", false);
    p.setRequestHeader("content-type", "application/json"); p.setRequestHeader("x-burrata-request", "1");
    p.send(JSON.stringify({{ code: "{code}", name: "Android app" }}));
  }} catch (e) {{}}
}})();"#
    );
    let url: tauri::Url = format!("http://{addr}/").parse().map_err(|e: url::ParseError| e.to_string())?;
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let built = WebviewWindowBuilder::new(&handle, "main", WebviewUrl::External(url))
            .initialization_script(&script)
            .build();
        if let Err(e) = built {
            log(&format!("window error: {e}"));
        }
    })
    .map_err(|e| e.to_string())
}

fn log(line: &str) {
    #[cfg(target_os = "android")]
    log::info!("{line}");
    #[cfg(not(target_os = "android"))]
    eprintln!("{line}");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("burrata"),
    );
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![run_a1b, read_a1b])
        .setup(|app| {
            let handle = app.handle().clone();
            runtime().spawn(async move {
                if let Err(e) = start_embedded(handle).await {
                    log(&format!("embedded daemon failed: {e}"));
                    let _ = std::fs::write(diag::files_dir().join("startup-error.txt"), e);
                }
            });
            if cfg!(debug_assertions) {
                runtime().spawn(async {
                    let _ = diag::run_all().await;
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Burrata");
}
