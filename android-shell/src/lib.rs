//! Burrata Android shell. Hosts the shared Svelte UI in the Tauri 2 Android
//! WebView and (debug builds) runs the A1b on-device diagnostics.

mod diag;

#[tauri::command]
async fn run_a1b() -> Result<String, String> {
    Ok(diag::run_all().await.to_string())
}

#[tauri::command]
fn read_a1b() -> Result<String, String> {
    std::fs::read_to_string(diag::files_dir().join("a1b.json")).map_err(|e| e.to_string())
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
        .setup(|_app| {
            if cfg!(debug_assertions) {
                std::thread::spawn(|| {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .worker_threads(2)
                        .build()
                        .expect("runtime");
                    rt.block_on(async {
                        let _ = diag::run_all().await;
                    });
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Burrata");
}
