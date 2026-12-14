//! Optional server-side library connectors: a Lidarr import step and a
//! Jellyfin "library changed" notification that run after a server-side
//! download finishes.
//!
//! Burrata (app or daemon) downloads into a staging folder. Albums are handed
//! to Lidarr (`DownloadedAlbumsScan`, which imports and renames into its root
//! folder); loose tracks go to a configured extras folder because Lidarr is
//! album-only. Jellyfin is then told which paths changed. Secrets are
//! write-only: they live in the credential store, never in settings, results,
//! events or logs.

mod jellyfin;
mod lidarr;
mod pipeline;
mod settings;
#[cfg(test)]
mod tests;

pub use jellyfin::{JellyfinClient, NotifyMode};
pub use lidarr::{AlbumStanding, LidarrClient};
pub use pipeline::{
    AlbumMeta, DownloadKind, ImportStatus, LibraryConnector, PollConfig, PostDownloadEvent,
    PostDownloadHook, PostDownloadOutcome, RetryPlan, STATUS_EVENT,
};
pub use settings::{
    credential_summary, load_settings, save_settings, validate_settings, ConnectorSettings,
    ImportMode, JellyfinNotifySettings, LidarrSettings, PathMapping, JELLYFIN_CREDENTIAL,
    LIDARR_CREDENTIAL,
};

/// Validate an HTTP(S) base URL (no credentials, query or fragment) and
/// return it without a trailing slash.
pub(crate) fn clean_base_url(label: &str, raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let parsed =
        url::Url::parse(raw).map_err(|_| format!("{label} URL must be a valid HTTP(S) URL"))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(format!(
            "{label} URL must be an HTTP(S) base URL without credentials or query parameters"
        ));
    }
    Ok(raw.trim_end_matches('/').to_owned())
}

pub(crate) fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Burrata/0.1")
        .build()
        .map_err(|_| "Could not start the HTTP client".to_string())
}

/// Describe a failed request without leaking the URL's query or any header.
pub(crate) fn describe_error(service: &str, error: &reqwest::Error) -> String {
    if error.is_timeout() {
        format!("{service} did not answer in time")
    } else {
        format!("Could not reach {service}")
    }
}

pub(crate) fn describe_status(service: &str, status: reqwest::StatusCode) -> String {
    match status.as_u16() {
        401 | 403 => format!("{service} rejected the API key (HTTP {})", status.as_u16()),
        code => format!("{service} returned HTTP {code}"),
    }
}
