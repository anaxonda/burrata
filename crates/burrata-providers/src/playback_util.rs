//! Small cancellation and deadline primitives shared by provider clients and
//! the playback source resolver.

use std::time::Duration;
use tokio::sync::watch;

/// Only an explicit true value cancels. A closed false channel has no more
/// updates, so keep this branch pending rather than turning closure into a
/// source failure or spinning on repeated receive errors.
pub async fn wait_for_cancellation(mut cancel: watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            if *cancel.borrow() {
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

/// Absolute monotonic deadline shared by every phase of one playback lookup.
/// Clones preserve the same instant; they never restart the startup budget.
#[derive(Clone, Copy, Debug)]
pub struct PlaybackDeadline(tokio::time::Instant);

impl PlaybackDeadline {
    pub fn after(budget: Duration) -> Self {
        Self(tokio::time::Instant::now() + budget)
    }

    pub fn at(instant: tokio::time::Instant) -> Self {
        Self(instant)
    }

    pub fn instant(self) -> tokio::time::Instant {
        self.0
    }

    pub fn remaining(self) -> Duration {
        self.0
            .saturating_duration_since(tokio::time::Instant::now())
    }

    pub fn cap(self, operation_limit: Duration) -> tokio::time::Instant {
        (tokio::time::Instant::now() + operation_limit).min(self.0)
    }
}

pub fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let decimal = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    };
    Some((decimal(start)?, decimal(end)?, decimal(total)?))
}

pub const EXTRACTION_ATTEMPTS_EXHAUSTED: &str = "Playback extraction attempts exhausted";

pub fn same_candidate_search_row(
    left: &burrata_core::models::Candidate,
    right: &burrata_core::models::Candidate,
) -> bool {
    left.provider == right.provider
        && left.id == right.id
        && left.url == right.url
        && left.title == right.title
        && left.uploader == right.uploader
        && left.duration_seconds == right.duration_seconds
        && left.source_metadata == right.source_metadata
}

#[cfg(unix)]
pub fn free_bytes_available(path: &std::path::Path) -> Option<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated path and `stats` points to writable
    // storage of the exact statvfs type. The pointer is read only on success.
    let result = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    u64::try_from(stats.f_bavail)
        .ok()?
        .checked_mul(u64::try_from(stats.f_frsize).ok()?)
}

#[cfg(windows)]
pub fn free_bytes_available(path: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut path = path.as_os_str().encode_wide().collect::<Vec<_>>();
    if path.contains(&0) {
        return None;
    }
    path.push(0);
    let mut available = 0;
    // SAFETY: `path` is NUL-terminated and `available` points to writable u64 storage.
    (unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } != 0)
        .then_some(available)
}

#[cfg(not(any(unix, windows)))]
pub fn free_bytes_available(_path: &std::path::Path) -> Option<u64> {
    None
}

pub fn apple_endpoint(path: &str, params: &[(&str, String)]) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(&format!("https://itunes.apple.com/{path}"))
        .map_err(|_| "Public catalog endpoint is invalid")?;
    url.query_pairs_mut()
        .extend_pairs(params.iter().map(|(key, value)| (*key, value.as_str())));
    Ok(url)
}

async fn bounded_body(
    mut response: reqwest::Response,
    max_bytes: usize,
    expected_origin: &reqwest::Url,
) -> Result<Vec<u8>, String> {
    if !response.status().is_success()
        || response.url().origin() != expected_origin.origin()
        || response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
    {
        return Err("Public catalog lookup was rejected or exceeded its size limit".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Public catalog lookup failed")?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err("Public catalog lookup exceeded its size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn apple_json(
    url: reqwest::Url,
    cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<serde_json::Value, String> {
    let addresses = crate::acquisition::public_addresses(&url).await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(10))
        .resolve_to_addrs(url.host_str().ok_or("Catalog host is missing")?, &addresses)
        .user_agent("Burrata/0.1 (public album metadata lookup)")
        .build()
        .map_err(|_| "Could not initialize public catalog lookup")?;
    let request_url = url.clone();
    let request = client.get(url).send();
    let response = tokio::select! {
        biased;
        _ = crate::playback_util::wait_for_cancellation(cancel) => return Err("Cancelled".into()),
        result = request => result.map_err(|_| "Public catalog metadata is unavailable")?,
    };
    let bytes = bounded_body(response, 512 * 1024, &request_url).await?;
    serde_json::from_slice(&bytes).map_err(|_| "Public catalog metadata is invalid".into())
}
