//! Host-local release notices. Keep the preference and cache outside the
//! library, so a restore or device sync cannot rewind the check or dismissal.
use burrata_core::ytdlp_update_state::CHECK_INTERVAL_MS;
use burrata_store::storage::Store;
use reqwest::{header, StatusCode};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{OnceLock, Weak},
    time::Duration,
};

const LATEST: &str = "https://api.github.com/repos/anaxonda/burrata/releases/latest";
const FILE: &str = "burrata-update.json";
const LIMIT: usize = 512 * 1024;
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Android supplies a fresh connectivity and metering check for each attempt.
pub static MOBILE_NETWORK_ALLOWED: OnceLock<fn() -> bool> = OnceLock::new();

#[derive(Default, Serialize, Deserialize)]
struct State {
    disabled: bool,
    checked: Option<i64>,
    tag: Option<String>,
    dismissed: Option<String>,
    etag: Option<String>,
}

fn stable(tag: &str) -> Option<Version> {
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    version.pre.is_empty().then_some(version)
}

fn installed() -> Option<Version> {
    if cfg!(debug_assertions) {
        return None;
    }
    stable(env!("BURRATA_APP_VERSION"))
}

impl State {
    fn load(dir: &Path) -> Result<Self, String> {
        match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let tmp = dir.join("burrata-update.json.tmp");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, bytes)
            .and_then(|_| std::fs::rename(tmp, dir.join(FILE)))
            .map_err(|e| e.to_string())
    }

    fn available(&self, own: Option<&Version>) -> Option<String> {
        let latest = stable(self.tag.as_deref()?)?;
        let version = latest.to_string();
        (!self.disabled
            && latest.cmp_precedence(own?).is_gt()
            && self.dismissed.as_ref() != Some(&version))
        .then_some(version)
    }

    fn hide(&mut self, own: Option<&Version>, version: Option<&str>) -> Result<(), String> {
        if version.is_none() || version != self.available(own).as_deref() {
            return Err("This update is no longer available.".into());
        }
        self.dismissed = version.map(str::to_owned);
        Ok(())
    }

    fn status(&self) -> Value {
        let version = self.available(installed().as_ref());
        json!({
            "enabled": !self.disabled,
            "version": version,
            "tag": version.as_ref().and(self.tag.as_ref()),
        })
    }

    async fn check(
        &mut self,
        dir: &Path,
        now: i64,
        own: Option<&Version>,
        online: fn() -> bool,
        url: &str,
    ) -> Result<(), String> {
        if self.disabled
            || own.is_none()
            || self
                .checked
                .is_some_and(|at| now.saturating_sub(at) < CHECK_INTERVAL_MS)
            || !online()
        {
            return Ok(());
        }
        // Reserve the day before any I/O with GitHub, including failed attempts.
        self.checked = Some(now);
        self.save(dir)?;
        let Ok(Some((tag, etag))) = fetch(url, self.etag.as_deref()).await else {
            return Ok(());
        };
        let previous = self.available(own);
        self.tag = Some(tag);
        self.etag = etag;
        self.save(dir)?;
        if let Some(version) = self.available(own).filter(|v| Some(v) != previous.as_ref()) {
            eprintln!("Burrata {version} is available");
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

async fn fetch(
    url: &str,
    etag: Option<&str>,
) -> Result<Option<(String, Option<String>)>, reqwest::Error> {
    // No redirects, inherited proxy credentials, cookies or identifying headers.
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .user_agent("Burrata")
        .build()?;
    let mut request = client.get(url);
    if let Some(tag) = etag {
        request = request.header(header::IF_NONE_MATCH, tag);
    }
    let mut response = request.send().await?;
    if response.status() != StatusCode::OK
        || response.content_length().is_some_and(|n| n > LIMIT as u64)
    {
        return Ok(None);
    }
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.len() <= 256)
        .map(str::to_owned);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > LIMIT - bytes.len() {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    let release = serde_json::from_slice::<Release>(&bytes).ok().filter(|r| {
        !r.draft && !r.prerelease && r.tag_name.len() <= 128 && stable(&r.tag_name).is_some()
    });
    Ok(release.map(|r| (r.tag_name, etag)))
}

fn online() -> bool {
    if cfg!(target_os = "android") {
        return MOBILE_NETWORK_ALLOWED
            .get()
            .is_some_and(|allowed| allowed());
    }
    // UDP connect only asks the kernel for a route. No probe packet is sent.
    [
        ("0.0.0.0:0", "192.0.2.1:443"),
        ("[::]:0", "[2001:db8::1]:443"),
    ]
    .iter()
    .any(|(local, remote)| {
        std::net::UdpSocket::bind(*local)
            .and_then(|s| s.connect(*remote))
            .is_ok()
    })
}

pub fn status(store: &Store) -> Value {
    store
        .data_directory()
        .and_then(|dir| State::load(dir).ok())
        .map(|s| s.status())
        .unwrap_or(Value::Null)
}

pub(crate) async fn change(
    store: &Store,
    action: &str,
    version: Option<&str>,
) -> Result<Value, String> {
    let _guard = LOCK.lock().await;
    let dir = store.data_directory().ok_or("Missing data directory")?;
    let mut state = State::load(dir)?;
    match action {
        "enable" => state.disabled = false,
        "disable" => state.disabled = true,
        "hide" => state.hide(installed().as_ref(), version)?,
        "check" => {
            state
                .check(
                    dir,
                    chrono::Utc::now().timestamp_millis(),
                    installed().as_ref(),
                    online,
                    LATEST,
                )
                .await?;
            return Ok(state.status());
        }
        _ => return Err("Invalid update action or version".into()),
    }
    state.save(dir)?;
    Ok(state.status())
}

pub async fn schedule(store: Weak<Store>) {
    use ring::rand::{SecureRandom, SystemRandom};
    if installed().is_none() {
        return;
    }
    let mut bytes = [0; 2];
    let _ = SystemRandom::new().fill(&mut bytes);
    tokio::time::sleep(Duration::from_secs(
        300 + u64::from(u16::from_le_bytes(bytes)) % 900,
    ))
    .await;
    loop {
        if let Some(store) = store.upgrade() {
            let _ = change(&store, "check", None).await;
        } else {
            return;
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn mock(status: &str, body: &str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/releases/latest", listener.local_addr().unwrap());
        let response =
            format!("HTTP/1.1 {status}\r\nETag: \"abc\"\r\nConnection: close\r\n\r\n{body}");
        let task = tokio::spawn(async move {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("missing release request")
                .unwrap();
            let mut data = Vec::new();
            while !data.ends_with(b"\r\n\r\n") {
                assert!(socket.read_buf(&mut data).await.unwrap() > 0);
            }
            let _ = socket.write_all(response.as_bytes()).await;
            String::from_utf8(data).unwrap()
        });
        (url, task)
    }

    #[tokio::test]
    async fn daily_anonymous_conditional_get_persists_across_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let own = stable("v0.1.9");
        let mut state = State::default();
        let (url, request) = mock(
            "200 OK",
            r#"{"draft":false,"prerelease":false,"tag_name":"v0.1.10"}"#,
        )
        .await;
        state.disabled = true;
        state
            .check(dir, 0, own.as_ref(), || true, &url)
            .await
            .unwrap();
        state.disabled = false;
        state
            .check(dir, 0, own.as_ref(), || false, &url)
            .await
            .unwrap();
        state.check(dir, 0, None, || true, &url).await.unwrap();
        assert!(state.checked.is_none());
        state
            .check(dir, 0, own.as_ref(), || true, &url)
            .await
            .unwrap();
        let headers = request.await.unwrap();
        assert!(headers.starts_with("GET /releases/latest HTTP/1.1"));
        assert!(headers.contains("user-agent: Burrata\r\n"));
        for line in headers.lines().skip(1).filter(|line| !line.is_empty()) {
            assert!(
                matches!(
                    line.split(':').next().unwrap(),
                    "user-agent" | "accept" | "host" | "accept-encoding"
                ),
                "{line}"
            );
        }
        let mut state = State::load(dir).unwrap();
        assert_eq!(state.available(own.as_ref()).as_deref(), Some("0.1.10"));
        assert!(state.available(stable("0.1.10+build").as_ref()).is_none());
        assert!(state.available(stable("0.2.0").as_ref()).is_none());
        assert!(state.available(stable("0.1.8-dev").as_ref()).is_none());
        let (url, request) = mock("304 Not Modified", "").await;
        state
            .check(
                dir,
                CHECK_INTERVAL_MS - 1,
                own.as_ref(),
                || panic!("not due"),
                &url,
            )
            .await
            .unwrap();
        state
            .check(dir, CHECK_INTERVAL_MS, own.as_ref(), || true, &url)
            .await
            .unwrap();
        assert!(request.await.unwrap().contains("if-none-match: \"abc\""));
        state.hide(own.as_ref(), Some("0.1.10")).unwrap();
        state.save(dir).unwrap();
        let mut state = State::load(dir).unwrap();
        assert!(state.available(own.as_ref()).is_none());
        let (url, request) = mock(
            "200 OK",
            r#"{"draft":false,"prerelease":false,"tag_name":"0.1.11"}"#,
        )
        .await;
        state
            .check(dir, 2 * CHECK_INTERVAL_MS, own.as_ref(), || true, &url)
            .await
            .unwrap();
        request.await.unwrap();
        assert!(state.hide(own.as_ref(), Some("0.1.10")).is_err());
        assert_eq!(state.available(own.as_ref()).as_deref(), Some("0.1.11"));
    }

    #[tokio::test]
    async fn rejected_replies_still_reserve_the_day() {
        let large =
            " ".repeat(LIMIT + 1) + r#"{"draft":false,"prerelease":false,"tag_name":"v2.0.0"}"#;
        for (status, body) in [
            ("429 Too Many Requests", ""),
            ("302 Found\r\nLocation: http://127.0.0.1:1", ""),
            (
                "200 OK",
                r#"{"draft":true,"prerelease":false,"tag_name":"v2.0.0"}"#,
            ),
            (
                "200 OK",
                r#"{"draft":false,"prerelease":true,"tag_name":"v2.0.0"}"#,
            ),
            (
                "200 OK",
                r#"{"draft":false,"prerelease":false,"tag_name":"v2.0.0-rc.1"}"#,
            ),
            ("200 OK", large.as_str()),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let (url, request) = mock(status, body).await;
            State::default()
                .check(tmp.path(), 123, stable("1.0.0").as_ref(), || true, &url)
                .await
                .unwrap();
            request.await.unwrap();
            let saved = State::load(tmp.path()).unwrap();
            assert_eq!(saved.checked, Some(123));
            assert!(saved.tag.is_none() && saved.etag.is_none());
        }
    }
}
