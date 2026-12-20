#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
fn main() {
    // glibc keeps one malloc arena (64-128 MB resident each) per busy thread; with dozens of tokio/blocking/decoder threads that fragments into
    // 1-2 GB of resident-but-free memory. Capping the arenas keeps the heap compact (measured: arenas dominate a 1.5 GB resident set).
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 4);
    }
    burrata_lib::mark_process_start();
    if std::env::args().any(|arg| arg == "--mcp") {
        if let Err(error) = burrata_lib::install_integration::mcp_launcher_main() {
            eprintln!("Burrata MCP: {error}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().any(|arg| arg == "--native-messaging" || arg == "--browser-native-host") {
        if let Err(error) = burrata_lib::browser_bridge::native_host_main() {
            eprintln!("Burrata native messaging: {error}");
            std::process::exit(1);
        }
        return;
    }
    burrata_lib::run();
}
