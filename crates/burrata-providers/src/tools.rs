//! Find packaged or installed tools without requiring GUI launchers to inherit a shell PATH.
use crate::env::ProviderEnv;
use std::path::PathBuf;
use std::sync::OnceLock;

// Only the standalone daemon owns the lifetime of the entire process.
/// Bind spawned tools to daemon exit even if shutdown cannot run.
pub fn bind_tools_to_daemon() {
    DAEMON.store(true, std::sync::atomic::Ordering::Release);
}

static DAEMON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Hide console-subsystem helper processes when launched by the Windows GUI.
/// Keep this scoped to Burrata-owned child processes; the optional external
/// player is configured separately because its visibility is user-facing.
/// `-format_whitelist` for any FFmpeg input that is not fully trusted: the
/// finite audio containers Burrata plays and converts. Playlist, manifest and
/// network demuxers (hls, dash, concat, sdp, rtsp ...) are left out, so FFmpeg
/// can never be talked into opening another URL or file itself.
pub const INPUT_FORMATS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,flac,mp3,ogg,wav,w64,aac,asf,ape,wv,aiff,mpc,mpc8,tta,caf,dsf,dsdiff,amr,ac3,eac3,dts,truehd,tak,au,xwma,oma,mpegts";

pub fn configure_no_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        #[cfg(target_os = "linux")]
        if DAEMON.load(std::sync::atomic::Ordering::Acquire) {
            let parent = std::process::id();
            // SAFETY: only async-signal-safe syscalls between fork and exec.
            // Check for death in the gap between fork and prctl as well.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() as u32 != parent {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }
    }
}

pub fn configure_no_console_tokio(command: &mut tokio::process::Command) {
    configure_no_console(command.as_std_mut());
    command.kill_on_drop(true);
}

/// Kill descendants before dropping or reaping the group leader. Only call
/// on children started in their own group, while we still own the child.
pub(crate) fn kill_group(child: &tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: the unreaped child pins this process group ID.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = child;
}

/// Keeps ownership of a helper group until its leader has been reaped.
pub struct ToolChild(tokio::process::Child);

impl ToolChild {
    pub fn spawn(command: &mut tokio::process::Command) -> std::io::Result<Self> {
        configure_no_console_tokio(command);
        command.spawn().map(Self)
    }

    pub fn child(&mut self) -> &mut tokio::process::Child {
        &mut self.0
    }
}

impl Drop for ToolChild {
    fn drop(&mut self) {
        kill_group(&self.0);
    }
}

static PROVIDER_ENV: OnceLock<ProviderEnv> = OnceLock::new();

/// Install the process environment once, before the first helper is spawned.
pub fn initialize(env: ProviderEnv) {
    let _ = PROVIDER_ENV.set(env);
}
/// The application version for user agents; the providers crate's own version
/// only before `initialize` (tests and tools that never install an environment).
pub fn app_version() -> &'static str {
    PROVIDER_ENV
        .get()
        .map_or(env!("CARGO_PKG_VERSION"), |env| env.app_version)
}
/// The AcoustID application key embedded in the app build, either installed by the desktop
/// ProviderEnv or compiled directly into the shared provider crate for headless/Android clients.
pub fn builtin_acoustid_key() -> Option<&'static str> {
    let key = PROVIDER_ENV
        .get()
        .and_then(|env| env.builtin_acoustid_key)
        .or(option_env!("BURRATA_ACOUSTID_CLIENT_KEY"))?;
    let key = key.trim();
    ((6..=64).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric())).then_some(key)
}
pub fn target_triple() -> &'static str {
    PROVIDER_ENV
        .get()
        .map_or(env!("BURRATA_PROVIDERS_TARGET"), |env| env.target_triple)
}
/// Android ships helper executables as `lib<name>.so` in the app's nativeLibraryDir (the only
/// app-private place Android 10+ lets a process exec from). Only these basenames resolve.
pub fn android_native_executable(name: &str, native_dir: &std::path::Path) -> Option<PathBuf> {
    matches!(name, "ffmpeg" | "ffprobe" | "fpcalc" | "burrata-recognize")
        .then(|| native_dir.join(format!("lib{name}.so")))
        .filter(|path| path.is_file())
}

pub fn bundled_executable(name: &str) -> Option<PathBuf> {
    // Burrata's own recognizer stands in wherever "songrec" is asked for.
    let name = if matches!(name, "songrec" | "SongRec") {
        "burrata-recognize"
    } else {
        name
    };
    if cfg!(target_os = "android") {
        let dir = std::env::var_os("BURRATA_NATIVE_LIB_DIR").map(PathBuf::from)?;
        return android_native_executable(name, &dir);
    }
    let name = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let mut roots = Vec::new();
    if let Some(env) = PROVIDER_ENV.get() {
        roots.push(env.resource_dir.clone());
        roots.push(env.resource_dir.join("resources"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            roots.push(parent.to_owned());
            roots.push(parent.join("../Resources"));
        }
    }
    roots
        .into_iter()
        .flat_map(|root| {
            [
                root.join("tools").join(target_triple()).join(&name),
                root.join("tools").join(&name),
            ]
        })
        .find(|path| path.is_file())
}

pub fn executable(configured: &str, default_name: &str) -> PathBuf {
    let configured = configured.trim();
    if let Some(name) = configured.strip_prefix("bundled:") {
        return bundled_executable(name)
            .unwrap_or_else(|| PathBuf::from(format!("burrata-missing-bundled-{name}")));
    }
    let system_only = configured.starts_with("system:");
    let configured = configured.strip_prefix("system:").unwrap_or(configured);
    let configured = if configured.is_empty() {
        default_name
    } else {
        configured
    };
    if let Some(relative) = configured.strip_prefix("~/") {
        if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
            return PathBuf::from(home).join(relative);
        }
    }
    let requested = PathBuf::from(configured);
    if requested.components().count() > 1 || requested.is_absolute() {
        return requested;
    }
    if !system_only {
        if let Some(path) = bundled_executable(configured) {
            return path;
        }
    }
    let name = if cfg!(windows) && requested.extension().is_none() {
        format!("{configured}.exe")
    } else {
        configured.to_owned()
    };
    let mut directories = Vec::new();
    if !system_only {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                directories.push(parent.join("tools"));
                directories.push(parent.join("../Resources/tools"));
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        directories.extend(std::env::split_paths(&path));
    }
    if cfg!(target_os = "macos") {
        directories.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
    }
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let home = PathBuf::from(home);
        directories.push(home.join(".local/bin"));
        directories.push(home.join(".deno/bin"));
    }
    directories
        .into_iter()
        .map(|directory| directory.join(&name))
        .find(|path| path.is_file())
        .unwrap_or(requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_helpers_resolve_only_approved_native_library_basenames() {
        let dir = std::env::temp_dir().join(format!("burrata-native-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["libffmpeg.so", "libevil.so"] {
            std::fs::write(dir.join(name), b"\x7fELF").unwrap();
        }
        assert_eq!(
            android_native_executable("ffmpeg", &dir),
            Some(dir.join("libffmpeg.so"))
        );
        assert_eq!(android_native_executable("evil", &dir), None);
        std::fs::write(dir.join("libburrata-recognize.so"), b"\x7fELF").unwrap();
        assert_eq!(
            android_native_executable("burrata-recognize", &dir),
            Some(dir.join("libburrata-recognize.so"))
        );
        assert_eq!(
            android_native_executable("ffprobe", &dir),
            None,
            "approved name but not shipped"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn explicit_tool_path_is_preserved() {
        assert_eq!(
            executable("/custom/tools/ffmpeg", "ffmpeg"),
            PathBuf::from("/custom/tools/ffmpeg")
        );
    }
    #[test]
    fn missing_tools_retain_a_useful_command_name() {
        assert_eq!(
            executable("", "burrata-absent-tool-8d061"),
            PathBuf::from("burrata-absent-tool-8d061")
        );
    }
}
