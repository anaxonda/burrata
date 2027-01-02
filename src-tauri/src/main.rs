#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
fn main() {
    // The player is this program without a window: nothing of GTK, the tray or the web view is
    // initialised.
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() == Some("--player") {
        std::process::exit(burrata_lib::player_main(arguments.collect()));
    }
    // glibc keeps one malloc arena (64-128 MB resident each) per busy thread; with dozens of tokio/blocking/decoder threads that fragments into
    // 1-2 GB of resident-but-free memory. Capping the arenas keeps the heap compact (measured: arenas dominate a 1.5 GB resident set).
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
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
