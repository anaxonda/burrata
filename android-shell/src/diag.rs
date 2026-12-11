//! A1b diagnostics: runs inside the real app process on the device and writes
//! `a1b.json` + `a1b.log` to the app files dir (pull with `adb run-as`).

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

const VIDEOS: [&str; 3] = ["uTFmHE-ITHA", "h1hFfuTJDp4", "Q71-WZ5IG7Y"];
const PLAYER: &str = "https://music.youtube.com/youtubei/v1/player?prettyPrint=false";
const PROFILE_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_6) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15";
const VISITOR_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";
const YTDLP_BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";

pub fn files_dir() -> PathBuf {
    std::env::var_os("BURRATA_FILES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir())
}
fn native_dir() -> PathBuf {
    std::env::var_os("BURRATA_NATIVE_LIB_DIR").map(PathBuf::from).unwrap_or_default()
}
fn ms(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0
}
fn log(line: &str) {
    #[cfg(target_os = "android")]
    log::info!("a1b {line}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(files_dir().join("a1b.log")) {
        let _ = writeln!(f, "{line}");
    }
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(5))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

// ---- (c) network / TLS ----
async fn net_check() -> Value {
    let c = match http() {
        Ok(c) => c,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let mut out = vec![];
    for url in [
        "https://www.youtube.com/generate_204",
        "https://music.youtube.com/",
        "https://github.com/",
        "https://example.com/",
    ] {
        let t = Instant::now();
        let r = c.get(url).header("User-Agent", VISITOR_UA).send().await;
        out.push(match r {
            Ok(r) => json!({"url": url, "status": r.status().as_u16(), "ms": ms(t)}),
            Err(e) => json!({"url": url, "error": format!("{e:?}"), "ms": ms(t)}),
        });
    }
    json!({"tls": "rustls + bundled webpki roots", "requests": out})
}

// ---- (a) direct InnerTube resolver ----
fn visitor_from_sw(text: &str) -> Option<String> {
    let payload = text.split_once('\n').map_or(text, |(_, r)| r).trim_start();
    let v: Value = serde_json::from_str(payload).ok()?;
    v.pointer("/0/2/0/0/13")?.as_str().map(str::to_owned)
}

async fn direct_one(c: &reqwest::Client, id: &str, itag: u64) -> Result<Value, String> {
    let t0 = Instant::now();
    let t = c
        .get("https://www.youtube.com/sw.js_data")
        .header("User-Agent", VISITOR_UA)
        .send()
        .await
        .map_err(|e| format!("visitor net: {e}"))?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let visitor = visitor_from_sw(&t).ok_or("VISITOR_CONTEXT_UNAVAILABLE")?;
    let t_visitor = ms(t0);
    let body = json!({"context":{"client":{"clientName":"VISIONOS","clientVersion":"0.1",
        "osName":"VISION_OS","osVersion":"1.3","deviceMake":"Apple","deviceModel":"RealityDevice14,1",
        "platform":"MOBILE","gl":"US","hl":"en","visitorData":visitor},
        "request":{"internalExperimentFlags":[],"useSsl":true},"user":{"lockedSafetyMode":false}},
        "videoId":id,"contentCheckOk":true,"racyCheckOk":true});
    let v: Value = c
        .post(PLAYER)
        .json(&body)
        .header("X-Goog-Api-Format-Version", "1")
        .header("X-YouTube-Client-Name", "101")
        .header("X-YouTube-Client-Version", "0.1")
        .header("Origin", "https://music.youtube.com")
        .header("X-Origin", "https://music.youtube.com")
        .header("Referer", "https://music.youtube.com/")
        .header("User-Agent", PROFILE_UA)
        .header("X-Goog-Visitor-Id", &visitor)
        .send()
        .await
        .map_err(|e| format!("player net: {e}"))?
        .json()
        .await
        .map_err(|e| format!("player json: {e:?}"))?;
    if v["playabilityStatus"]["status"] != "OK" {
        return Err(format!("PLAYABILITY_REJECTED {}", v["playabilityStatus"]["status"]));
    }
    let f = ["formats", "adaptiveFormats"]
        .iter()
        .flat_map(|k| v["streamingData"][*k].as_array().into_iter().flatten())
        .find(|f| f["itag"].as_u64() == Some(itag))
        .ok_or("FORMAT_UNAVAILABLE")?;
    if f["signatureCipher"].is_string() || f["cipher"].is_string() {
        return Err("CIPHER_REQUIRED".into());
    }
    let url = url::Url::parse(f["url"].as_str().ok_or("no url")?).map_err(|e| e.to_string())?;
    if url.query_pairs().any(|(k, _)| k == "n") {
        return Err("N_TRANSFORM_REQUIRED".into());
    }
    let t_url = ms(t0);
    let t1 = Instant::now();
    let mut r = c
        .get(url)
        .header("Range", "bytes=0-262143")
        .header("User-Agent", PROFILE_UA)
        .send()
        .await
        .map_err(|e| format!("media net: {e}"))?;
    let status = r.status().as_u16();
    let (mut first, mut bytes) = (None, 0usize);
    while let Some(ch) = r.chunk().await.map_err(|e| format!("media body: {e:?}"))? {
        first.get_or_insert_with(|| ms(t1));
        bytes += ch.len();
    }
    Ok(json!({"id": id, "itag": itag, "ok": status == 206 || status == 200, "mediaHttp": status,
        "bytes": bytes, "msVisitor": t_visitor, "msToUrl": t_url, "msFirstByteFromStart": t_url + first.unwrap_or(0.0),
        "msTotal": ms(t0)}))
}

async fn direct_check() -> Value {
    let c = match http() {
        Ok(c) => c,
        Err(e) => return json!({"error": e}),
    };
    let mut out = vec![];
    for id in VIDEOS {
        let mut errors = vec![];
        let mut res = None;
        for attempt in 1..=2 {
            match direct_one(&c, id, 251).await {
                Ok(mut v) => {
                    v["attempts"] = json!(attempt);
                    v["earlierErrors"] = json!(errors);
                    res = Some(v);
                    break;
                }
                Err(e) => errors.push(e),
            }
        }
        out.push(res.unwrap_or_else(|| json!({"id": id, "ok": false, "errors": errors})));
    }
    json!(out)
}

// ---- (b) exec policy + bundled Python ----
async fn run_cmd(mut cmd: tokio::process::Command, secs: u64) -> Value {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let t = Instant::now();
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return json!({"spawned": false, "error": e.to_string(), "errno": e.raw_os_error(), "ms": ms(t)});
        }
    };
    match tokio::time::timeout(Duration::from_secs(secs), child.wait_with_output()).await {
        Ok(Ok(o)) => json!({"spawned": true, "exit": o.status.code(), "signal": signal_of(&o.status),
            "stdout": trunc(&String::from_utf8_lossy(&o.stdout)), "stderr": trunc(&String::from_utf8_lossy(&o.stderr)), "ms": ms(t)}),
        Ok(Err(e)) => json!({"spawned": true, "error": e.to_string(), "ms": ms(t)}),
        Err(_) => json!({"spawned": true, "error": "timeout", "ms": ms(t)}),
    }
}
fn signal_of(s: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    s.signal()
}
fn trunc(s: &str) -> String {
    let s = s.trim();
    if s.len() > 600 { format!("{}...[{} bytes]", &s[..s.char_indices().nth(600).map_or(s.len(), |x| x.0)], s.len()) } else { s.to_string() }
}

fn py_cmd(launcher: &Path, extra_env: &[(&str, String)]) -> tokio::process::Command {
    let files = files_dir();
    let mut cmd = tokio::process::Command::new(launcher);
    cmd.env("PYTHONHOME", files.join("py"))
        .env("LD_LIBRARY_PATH", native_dir())
        .env("HOME", files.join("home"))
        .env("TMPDIR", files.join("tmp"))
        .env("PYTHONDONTWRITEBYTECODE", "0")
        .env("SSL_CERT_FILE", files.join("cacert.pem"));
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd
}

fn build_cacert() -> Value {
    let out = files_dir().join("cacert.pem");
    let t = Instant::now();
    let dir = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"]
        .into_iter()
        .find(|d| Path::new(d).is_dir());
    let Some(dir) = dir else { return json!({"ok": false, "error": "no system cacerts dir"}) };
    let mut names: Vec<_> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    names.sort();
    let mut pem = String::new();
    let mut n = 0;
    for p in names {
        if let Ok(s) = std::fs::read_to_string(&p) {
            if let Some(i) = s.find("-----BEGIN CERTIFICATE-----") {
                pem.push_str(&s[i..]);
                pem.push('\n');
                n += 1;
            }
        }
    }
    let r = std::fs::write(&out, pem);
    json!({"ok": r.is_ok(), "dir": dir, "certs": n, "ms": ms(t)})
}

async fn exec_check() -> Value {
    let native = native_dir();
    let files = files_dir();
    let launcher = native.join("libpylauncher.so");
    let mut out = serde_json::Map::new();
    out.insert("nativeLibraryDir".into(), json!(native.display().to_string()));
    out.insert("launcherPresentInNativeDir".into(), json!(launcher.exists()));

    // 1. exec straight from nativeLibraryDir
    let mut c = py_cmd(&launcher, &[]);
    c.arg("-c").arg("import sys,ssl,json,zlib;print(sys.version.split()[0], ssl.OPENSSL_VERSION)");
    out.insert("exec_nativeLibraryDir".into(), run_cmd(c, 30).await);

    // 2. exec a copy from app-private files dir (expected blocked on targetSdk >= 29)
    let copy = files.join("pylauncher-copy");
    let _ = std::fs::copy(&launcher, &copy);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755));
    }
    let mut c = py_cmd(&copy, &[]);
    c.arg("-c").arg("print('ok')");
    out.insert("exec_appFilesDir".into(), run_cmd(c, 30).await);

    // 3. app-private copy through the system linker (the "linker64 trick")
    let mut c = py_cmd(Path::new("/system/bin/linker64"), &[]);
    c.arg(&copy).arg("-c").arg("print('ok')");
    out.insert("exec_appFilesDir_via_linker64".into(), run_cmd(c, 30).await);
    let _ = std::fs::remove_file(&copy);
    Value::Object(out)
}

async fn ytdlp_check() -> Value {
    let files = files_dir();
    for d in ["home", "tmp", "ytdlp", "ytdlp-cache"] {
        let _ = std::fs::create_dir_all(files.join(d));
    }
    let launcher = native_dir().join("libpylauncher.so");
    let mut out = serde_json::Map::new();
    out.insert("cacert".into(), build_cacert());

    // Download + verify yt-dlp (runtime update path).
    let c = match http() {
        Ok(c) => c,
        Err(e) => return json!({"error": e}),
    };
    let t = Instant::now();
    let mut attempts = 0;
    let dl = loop {
        attempts += 1;
        let r = download_ytdlp(&c, &files).await;
        if r.is_ok() || attempts >= 4 {
            break r;
        }
        log(&format!("yt-dlp download attempt {attempts} failed: {:?}", r.as_ref().err()));
        tokio::time::sleep(Duration::from_millis(1500)).await;
    };
    let mut dlv = dl.unwrap_or_else(|e| json!({"ok": false, "error": e}));
    dlv["attempts"] = json!(attempts);
    dlv["ms"] = json!(ms(t));
    out.insert("download".into(), dlv);
    run_ytdlp_runs(out, &files, &launcher).await
}

async fn download_ytdlp(c: &reqwest::Client, files: &Path) -> Result<Value, String> {
    {
        let sums = c.get(format!("{YTDLP_BASE}/SHA2-256SUMS")).send().await.map_err(|e| format!("sums: {e:?}"))?
            .text().await.map_err(|e| format!("sums body: {e:?}"))?;
        let want = sums.lines().find_map(|l| {
            let (h, n) = l.split_once(char::is_whitespace)?;
            (n.trim().trim_start_matches('*') == "yt-dlp").then(|| h.to_string())
        }).ok_or("yt-dlp not in SHA2-256SUMS")?;
        let bytes = c.get(format!("{YTDLP_BASE}/yt-dlp")).send().await.map_err(|e| format!("zipapp: {e:?}"))?
            .bytes().await.map_err(|e| format!("zipapp body: {e:?}"))?;
        let got = format!("{:x}", Sha256::digest(&bytes));
        if got != want {
            return Err(format!("checksum mismatch {got} != {want}"));
        }
        std::fs::write(files.join("ytdlp/yt-dlp"), &bytes).map_err(|e| e.to_string())?;
        Ok::<_, String>(json!({"ok": true, "bytes": bytes.len(), "sha256": got}))
    }
}

async fn run_ytdlp_runs(mut out: serde_json::Map<String, Value>, files: &Path, launcher: &Path) -> Value {
    let launcher = launcher.to_path_buf();
    let zipapp = files.join("ytdlp/yt-dlp");
    let cache = files.join("ytdlp-cache").display().to_string();
    let mut c = py_cmd(&launcher, &[]);
    c.arg(&zipapp).arg("--version");
    out.insert("version".into(), run_cmd(c, 60).await);
    let mut runs = vec![];
    for id in VIDEOS {
        let mut c = py_cmd(&launcher, &[]);
        c.arg(&zipapp).args(["--cache-dir", &cache, "--no-warnings", "--no-playlist", "-f", "251", "-g"])
            .arg(format!("https://www.youtube.com/watch?v={id}"));
        let mut r = run_cmd(c, 120).await;
        // Don't log signed media URLs; keep host only.
        if let Some(s) = r["stdout"].as_str() {
            let host = url::Url::parse(s.lines().next().unwrap_or("")).ok().and_then(|u| u.host_str().map(str::to_owned));
            r["stdout"] = json!(format!("url host={host:?} len={}", s.len()));
        }
        r["id"] = json!(id);
        runs.push(r);
    }
    out.insert("extract_251".into(), json!(runs));
    Value::Object(out)
}

// ---- local audio: low-volume test tone through cpal (AAudio on Android) ----
fn tone_check() -> Value {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let t = Instant::now();
    let host = cpal::default_host();
    let Some(dev) = host.default_output_device() else {
        return json!({"ok": false, "error": "no default output device", "ms": ms(t)});
    };
    let cfg = match dev.default_output_config() {
        Ok(c) => c,
        Err(e) => return json!({"ok": false, "error": format!("config: {e}")}),
    };
    let sr = cfg.sample_rate() as f32;
    let ch = cfg.channels() as usize;
    let mut phase = 0f32;
    let err_seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let e2 = err_seen.clone();
    let callbacks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c2 = callbacks.clone();
    let mut fill = move |n_frames: usize, mut put: Box<dyn FnMut(usize, f32) + '_>| {
        for i in 0..n_frames {
            let s = (phase * std::f32::consts::TAU).sin() * 0.03;
            phase = (phase + 440.0 / sr).fract();
            put(i, s);
        }
    };
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_output_stream(
            &cfg.config(),
            move |data: &mut [f32], _| {
                c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let frames = data.len() / ch;
                fill(frames, Box::new(|i, s| for k in 0..ch { data[i * ch + k] = s }));
            },
            move |_| { e2.fetch_add(1, std::sync::atomic::Ordering::Relaxed); },
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_output_stream(
            &cfg.config(),
            move |data: &mut [i16], _| {
                c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let frames = data.len() / ch;
                fill(frames, Box::new(|i, s| for k in 0..ch { data[i * ch + k] = (s * 32767.0) as i16 }));
            },
            move |_| { e2.fetch_add(1, std::sync::atomic::Ordering::Relaxed); },
            None,
        ),
        f => return json!({"ok": false, "error": format!("unsupported sample format {f:?}")}),
    };
    let stream = match stream {
        Ok(s) => s,
        Err(e) => return json!({"ok": false, "error": format!("build stream: {e}"), "ms": ms(t)}),
    };
    if let Err(e) = stream.play() {
        return json!({"ok": false, "error": format!("play: {e}")});
    }
    let started = ms(t);
    std::thread::sleep(Duration::from_millis(1500));
    drop(stream);
    json!({"ok": callbacks.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "device": dev.description().map(|d| format!("{d:?}")).unwrap_or_default(),
        "sampleRate": sr, "channels": ch, "format": format!("{:?}", cfg.sample_format()),
        "callbacks": callbacks.load(std::sync::atomic::Ordering::Relaxed),
        "streamErrors": err_seen.load(std::sync::atomic::Ordering::Relaxed),
        "msToStart": started, "amplitude": 0.03, "seconds": 1.5})
}

pub async fn run_all() -> Value {
    let _ = std::fs::remove_file(files_dir().join("a1b.log"));
    let t = Instant::now();
    log("A1b start");
    let net = net_check().await;
    log(&format!("net {net}"));
    let direct = direct_check().await;
    log(&format!("direct {direct}"));
    let exec = exec_check().await;
    log(&format!("exec {exec}"));
    let ytdlp = ytdlp_check().await;
    log(&format!("ytdlp {ytdlp}"));
    let tone = tokio::task::spawn_blocking(tone_check).await.unwrap_or_else(|e| json!({"ok": false, "error": e.to_string()}));
    log(&format!("tone {tone}"));
    let all = json!({"net": net, "direct": direct, "exec": exec, "ytdlp": ytdlp, "tone": tone, "totalMs": ms(t)});
    let _ = std::fs::write(files_dir().join("a1b.json"), serde_json::to_string_pretty(&all).unwrap_or_default());
    log("A1b done");
    all
}
