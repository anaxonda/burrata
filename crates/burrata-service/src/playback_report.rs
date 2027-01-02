//! The playback diagnostic report: assembled here, saved to a file by whoever asked for it.
//! Only bounded, redacted facts; no paths, queue contents or secrets.
use burrata_core::models::Settings;
use burrata_providers::{acquisition, playback_diagnostics, playback_diagnostics_context, tools};
use serde_json::Value;

/// The report and how many events it holds.
pub async fn playback_report(
    settings: &Settings,
    snapshot: &Value,
    tester_observations: Option<&Value>,
) -> (Value, usize) {
    let diagnostics = playback_diagnostics::export();
    let mut playback_context =
        playback_diagnostics_context::project(snapshot, tools::target_triple());
    if let Some(observations) = tester_observations.and_then(serde_json::Value::as_object) {
        let mut safe = serde_json::Map::new();
        for (key, allowed) in [
            ("browserPlayback", &["not_tested", "works", "fails"][..]),
            (
                "alternateNetworkPlayback",
                &["not_tested", "works", "fails"][..],
            ),
            ("vpn", &["unknown", "enabled", "disabled"][..]),
        ] {
            if let Some(value) = observations
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|value| allowed.contains(value))
            {
                safe.insert(key.into(), serde_json::json!(value));
            }
        }
        if let Some(context) = playback_context.as_object_mut() {
            context.insert("testerObservations".into(), serde_json::Value::Object(safe));
        }
    }
    let count = diagnostics.status.event_count + diagnostics.status.native_event_count;
    let binary_identity =
        tokio::task::spawn_blocking(playback_diagnostics::current_executable_fingerprint)
            .await
            .unwrap_or_else(
                |_| serde_json::json!({"status":"unavailable","reason":"worker_unavailable"}),
            );
    #[cfg(target_os = "macos")]
    let os_version = {
        let asked = tokio::task::spawn_blocking(|| {
            std::process::Command::new("/usr/bin/sw_vers")
                .arg("-productVersion")
                .output()
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), asked)
            .await
            .ok()
            .and_then(|joined| joined.ok())
            .and_then(|output| output.ok())
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|value| playback_diagnostics_context::safe_os_version(&value))
    };
    #[cfg(not(target_os = "macos"))]
    let os_version: Option<String> = None;
    let helpers = acquisition::check_dependencies(&settings).await.into_iter().map(|dependency| {
        let version = dependency.version.as_deref().and_then(playback_diagnostics::numeric_helper_version);
        serde_json::json!({"availabilityState":if dependency.name == "yt-dlp-ejs" { "unknown" } else if dependency.available { "available" } else { "unavailable" },"name":dependency.name,"available":if dependency.name == "yt-dlp-ejs" { None } else { Some(dependency.available) },"version":version})
    }).collect::<Vec<_>>();
    let configured = |names: &[&str]| {
        names
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    };
    let network_environment = serde_json::json!({
        "httpProxyConfigured":configured(&["HTTP_PROXY", "http_proxy"]),
        "httpsProxyConfigured":configured(&["HTTPS_PROXY", "https_proxy"]),
        "allProxyConfigured":configured(&["ALL_PROXY", "all_proxy"]),
        "noProxyConfigured":configured(&["NO_PROXY", "no_proxy"]),
        "customCaConfigured":configured(&["SSL_CERT_FILE", "SSL_CERT_DIR", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE"]),
        "systemProxyChecked":false, "streamProbesUseProxy":false
    });
    let mut report = serde_json::json!({"diagnosticRevision":4,"networkEnvironment":network_environment,"diagnosticCoverage":{"publicSourcePages":true,"redactedExtractorErrors":true,"streamAuthorizationIndicators":true,"externalComparisons":"not_run"},"appVersion":env!("BURRATA_APP_VERSION"),"platform":std::env::consts::OS,"osVersion":os_version,"architecture":std::env::consts::ARCH,"targetTriple":tools::target_triple(),"runtimePlayback":playback_context,"helpers":helpers,"settings":{"matchingLevel":settings.matching_level,"primaryStreamingSource":(["youtube","soundcloud","monochrome"].into_iter().find(|provider| *provider == settings.preferred_streaming_source)),"fallbackEnabled":settings.streaming_fallback_enabled,"fallbackSources":settings.streaming_fallback_sources.iter().filter(|provider| matches!(provider.as_str(),"youtube"|"soundcloud"|"monochrome")).take(3).collect::<Vec<_>>(),"fallbackDelayMs":settings.streaming_fallback_delay_ms,"startupTimeoutSeconds":settings.playback_startup_timeout_seconds,"bandcampFallbackEnabled":settings.bandcamp_fallback_enabled,"overridePlaylistTrackUrls":settings.override_playlist_track_urls},"playback":diagnostics});
    report["buildProvenance"] = serde_json::json!({"executable":binary_identity});
    report["settings"]["flexibleMatching"] =
        serde_json::to_value(settings.flexible_matching).unwrap_or(serde_json::Value::Null);
    report["diagnosticCoverage"]["nativeTimeline"] = serde_json::json!(true);
    report["diagnosticCoverage"]["physicalAudio"] = serde_json::json!("not_captured");
    report["diagnosticCoverage"]["deviceIdentity"] = serde_json::json!("not_collected");
    report["diagnosticCoverage"]["powerSleepWakeEvents"] = serde_json::json!("not_collected");
    (report, count)
}
