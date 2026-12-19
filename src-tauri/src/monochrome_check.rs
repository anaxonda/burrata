//! The person's Monochrome check (Cloudflare Turnstile), done in a small window
//! on monochrome.st with its own isolated session. Burrata never solves or
//! bypasses the challenge: the person ticks the box; the window's page script
//! reports the proof (and resolver origin/bearer) the page itself used, which
//! is kept in memory only (see `burrata_providers::monochrome_verification`).
use burrata_providers::monochrome_verification::{
    MonochromeCheckNotifier, MonochromeVerification, VerificationStatus,
};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

pub(crate) const CHECK_LABEL: &str = "monochrome-check";
const CHECK_URL: &str = "https://monochrome.st/";
pub(crate) const NEEDED_EVENT: &str = "monochrome-check-needed";
pub(crate) const CHANGED_EVENT: &str = "monochrome-verification-changed";

/// Runs in every page of the check window. Watches the page's own requests for
/// the Turnstile proof header and reports it once; also reads a stored proof.
/// It sends nothing anywhere except to the app through its IPC bridge.
const CAPTURE_SCRIPT: &str = r#"
(function () {
  if (window.top !== window || window.__burrataCheck) return;
  window.__burrataCheck = true;
  var sent = "";
  function report(jwt, origin, auth) {
    if (!jwt || jwt === sent) return;
    sent = jwt;
    try {
      window.__TAURI_INTERNALS__.invoke("submit_monochrome_verification",
        { jwt: String(jwt), origin: origin ? String(origin) : null, authorization: auth ? String(auth) : null });
    } catch (e) {}
  }
  function fromHeaders(url, headers) {
    try {
      var h = new Headers(headers || {});
      var jwt = h.get("x-turnstile-jwt");
      if (jwt) report(jwt, new URL(url, location.href).origin, h.get("authorization"));
    } catch (e) {}
  }
  var f = window.fetch;
  window.fetch = function (input, init) {
    try {
      var url = typeof input === "string" ? input : (input && input.url) || String(input);
      var headers = (init && init.headers) || (input && input.headers);
      fromHeaders(url, headers);
    } catch (e) {}
    return f.apply(this, arguments);
  };
  var open = XMLHttpRequest.prototype.open, set = XMLHttpRequest.prototype.setRequestHeader;
  XMLHttpRequest.prototype.open = function (m, u) { this.__bUrl = u; this.__bH = {}; return open.apply(this, arguments); };
  XMLHttpRequest.prototype.setRequestHeader = function (k, v) {
    try { this.__bH[k] = v; fromHeaders(this.__bUrl, this.__bH); } catch (e) {}
    return set.apply(this, arguments);
  };
  document.addEventListener("DOMContentLoaded", function () {
    var bar = document.createElement("div");
    bar.textContent = "Burrata: tick the check box, then press play on any track. This window closes when it is done.";
    bar.style.cssText = "position:fixed;z-index:2147483647;left:0;right:0;top:0;padding:6px 10px;font:13px sans-serif;background:#222;color:#fff;text-align:center";
    document.body.appendChild(bar);
  });
})();
"#;

pub(crate) struct TauriCheckNotifier(pub(crate) AppHandle);

impl MonochromeCheckNotifier for TauriCheckNotifier {
    fn check_needed(&self, reason: &'static str) {
        let _ = self
            .0
            .emit(NEEDED_EVENT, serde_json::json!({ "reason": reason }));
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckStatus {
    #[serde(flatten)]
    status: VerificationStatus,
    /// False where the check cannot be done (web player, headless server).
    supported: bool,
    window_open: bool,
}

#[tauri::command]
pub(crate) fn get_monochrome_verification(
    app: AppHandle,
    verification: State<'_, Arc<MonochromeVerification>>,
) -> CheckStatus {
    CheckStatus {
        status: verification.status(),
        supported: true,
        window_open: app.get_webview_window(CHECK_LABEL).is_some(),
    }
}

#[tauri::command]
pub(crate) fn open_monochrome_verification(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(CHECK_LABEL) {
        window
            .show()
            .map_err(|_| "Could not show the Monochrome check")?;
        window.set_focus().ok();
        return Ok(());
    }
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "App data folder unavailable")?
        .join("monochrome-check");
    std::fs::create_dir_all(&dir).map_err(|_| "Could not prepare the Monochrome check")?;
    let url = url::Url::parse(CHECK_URL).map_err(|_| "Monochrome address is invalid")?;
    let builder = WebviewWindowBuilder::new(&app, CHECK_LABEL, WebviewUrl::External(url))
        .title("Monochrome check — Burrata")
        .inner_size(1000.0, 760.0)
        .initialization_script(CAPTURE_SCRIPT);
    // Same rule as the provider sign-in windows: WebKitGTK ignores its context in incognito.
    #[cfg(target_os = "linux")]
    let builder = builder.incognito(false);
    #[cfg(not(target_os = "linux"))]
    let builder = builder.incognito(true);
    builder
        .data_directory(dir)
        .build()
        .map_err(|_| "Could not open the Monochrome check window".to_owned())?;
    Ok(())
}

/// Called only by the check window's page script (see the `monochrome-check`
/// capability). Stores the proof, closes the window, tells the app.
#[tauri::command]
pub(crate) fn submit_monochrome_verification(
    window: tauri::WebviewWindow,
    verification: State<'_, Arc<MonochromeVerification>>,
    jwt: String,
    origin: Option<String>,
    authorization: Option<String>,
) -> Result<(), String> {
    if window.label() != CHECK_LABEL {
        return Err("Not available".into());
    }
    verification
        .store_capture(&jwt, origin.as_deref(), authorization.as_deref())
        .map_err(|error| error.message().to_owned())?;
    let app = window.app_handle().clone();
    let _ = app.emit(CHANGED_EVENT, verification.status());
    let _ = window.close();
    Ok(())
}
