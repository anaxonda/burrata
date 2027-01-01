//! The surface contract: one call suite for anything that serves the
//! automation API (the headless daemon today; the desktop app can run the same
//! suite through a `Target` built from its discovery file). The suite only
//! uses the public wire format, so it checks the behaviour the CLI and MCP
//! bridge rely on.
//!
//! Expectations about seeded data: the target library holds exactly
//! [`SEEDED_TITLE`] by [`SEEDED_ARTIST`] (one saved track).
#![allow(dead_code)]

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;

pub const SEEDED_TITLE: &str = "Contract Song";
pub const SEEDED_ARTIST: &str = "Contract Artist";

/// Where a server lives and the two credentials the test holds for it.
pub struct Target {
    /// `http://host:port` (no path).
    pub base: String,
    pub full_token: String,
    pub read_token: String,
    /// True when the target has no webview (UI tools must be absent and
    /// answer UNSUPPORTED).
    pub headless: bool,
}

impl Target {
    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap()
    }

    pub async fn get(&self, path: &str, token: Option<&str>) -> (u16, Value) {
        let mut request = Self::client().get(format!("{}{path}", self.base));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    /// POST one call; returns (HTTP status, response body).
    pub async fn call_raw(&self, token: Option<&str>, body: Value) -> (u16, Value) {
        let mut request = Self::client()
            .post(format!("{}/v1/call", self.base))
            .json(&body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    /// Call as `token`; Ok(result) or Err(error code).
    pub async fn call(&self, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
        self.call_with(token, json!({"name":name,"arguments":arguments}))
            .await
    }

    pub async fn call_with(&self, token: &str, body: Value) -> Result<Value, String> {
        let (status, body) = self.call_raw(Some(token), body).await;
        assert_eq!(status, 200, "call transport status: {body}");
        if body["isError"] == json!(true) {
            eprintln!("call error: {}", body["content"][0]["text"]);
            Err(body["structuredContent"]["error"]["code"]
                .as_str()
                .unwrap_or("?")
                .to_owned())
        } else {
            Ok(body["structuredContent"]["result"].clone())
        }
    }
}

fn tool_names(listing: &Value) -> Vec<String> {
    listing["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

pub async fn run(target: &Target) {
    tools_listing_hides_ui_tools(target).await;
    artist_places_listings_match_credential(target).await;
    conditional_listing_rechecks_bearer_scope(target).await;
    reads_seeded_data(target).await;
    control_call_with_dry_run(target).await;
    ui_only_tool_is_unsupported(target).await;
    authentication_and_read_token_scope(target).await;
    events_follow_a_mutation(target).await;
    wait_for_tool(target).await;
}

async fn tools_listing_hides_ui_tools(target: &Target) {
    let (status, listing) = target.get("/v1/tools", Some(&target.full_token)).await;
    assert_eq!(status, 200);
    let names = tool_names(&listing);
    for expected in [
        "library_stats",
        "query_tracks",
        "create_playlist",
        "get_capabilities",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "{expected} listed"
        );
    }
    // The `/automation` alias serves the same listing.
    let (_, alias) = target
        .get("/automation/tools", Some(&target.full_token))
        .await;
    assert_eq!(tool_names(&alias), names);
    // The detailed listing carries effects; no listed tool drives the UI.
    let (_, commands) = target.get("/v1/commands", Some(&target.full_token)).await;
    for command in commands["tools"].as_array().unwrap() {
        let effects = command["effects"].as_array().cloned().unwrap_or_default();
        if target.headless {
            assert!(
                !effects.iter().any(|effect| effect == "UiBridge"),
                "{} drives the UI but is listed",
                command["name"]
            );
        }
    }
    if target.headless {
        for ui in [
            "navigate_ui",
            "capture_main_ui",
            "search_ui",
            "interact_queue_ui",
        ] {
            assert!(!names.iter().any(|name| name == ui), "{ui} must be hidden");
        }
    }
    // The read token sees read tools only.
    let (_, read) = target.get("/v1/tools", Some(&target.read_token)).await;
    let read_names = tool_names(&read);
    assert!(read_names.iter().any(|name| name == "library_stats"));
    assert!(!read_names.iter().any(|name| name == "create_playlist"));
}

async fn artist_places_listings_match_credential(target: &Target) {
    const PRIVATE: &str = "library_artists_by_area";
    const PUBLIC: &[&str] = &[
        "search_artist_areas",
        "list_artists_by_area",
        "get_artist_popularity",
    ];
    let client = Target::client();
    for (token, full) in [(&target.full_token, true), (&target.read_token, false)] {
        let mut listings = Vec::new();
        for path in ["/v1/tools", "/automation/tools", "/v1/commands"] {
            let (status, listing) = target.get(path, Some(token)).await;
            assert_eq!(status, 200, "{path}");
            listings.push((path, listing));
        }
        let available = client
            .get(format!("{}/v1/commands", target.base))
            .bearer_auth(token)
            .header(burrata_service::catalog_http::AVAILABLE_TOOLS_HEADER, "1")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        listings.push(("available commands", available));
        let capabilities = target
            .call(token, "get_capabilities", json!({}))
            .await
            .unwrap();
        assert_eq!(
            capabilities["credentialScope"],
            if full { "full" } else { "read" }
        );
        listings.push(("get_capabilities", capabilities));

        for (surface, listing) in listings {
            let tools = listing["tools"].as_array().expect("tools array");
            let private = tools.iter().find(|tool| tool["name"] == PRIVATE);
            assert_eq!(
                private.is_some(),
                full,
                "{surface}: the private tool requires full credentials"
            );
            if let Some(tool) = private {
                assert_eq!(tool["scope"], "read", "{surface}");
            }
            for name in PUBLIC {
                assert!(
                    tools.iter().any(|tool| tool["name"] == *name),
                    "{surface}: missing public tool {name}"
                );
            }
        }
    }

    let arguments = json!({"areaMbid":"10000000-0000-4000-8000-000000000001"});
    assert_eq!(
        target
            .call(&target.read_token, PRIVATE, arguments.clone())
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    let owner = target
        .call(&target.full_token, PRIVATE, arguments)
        .await
        .unwrap();
    assert!(owner["items"].as_array().unwrap().is_empty());
}

async fn conditional_listing_rechecks_bearer_scope(target: &Target) {
    use reqwest::header::{ETAG, IF_NONE_MATCH};
    use reqwest::StatusCode;

    let client = Target::client();
    let commands = || client.get(format!("{}/v1/commands", target.base));
    let full = commands()
        .bearer_auth(&target.full_token)
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::OK);
    let tag = full.headers()[ETAG].clone();
    let full_tools: Value = full.json().await.unwrap();
    assert!(tool_names(&full_tools)
        .iter()
        .any(|name| name == "create_playlist"));

    let current = commands()
        .bearer_auth(&target.full_token)
        .header(IF_NONE_MATCH, tag.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(current.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(current.headers()[ETAG], tag);
    assert!(current.bytes().await.unwrap().is_empty());

    let denied = commands()
        .header(IF_NONE_MATCH, tag.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert!(!denied.headers().contains_key(ETAG));

    let narrowed = commands()
        .bearer_auth(&target.read_token)
        .header(IF_NONE_MATCH, tag.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(narrowed.status(), StatusCode::OK);
    assert_ne!(narrowed.headers()[ETAG], tag);
    let read_tools: Value = narrowed.json().await.unwrap();
    assert!(!tool_names(&read_tools)
        .iter()
        .any(|name| name == "create_playlist"));
}

async fn reads_seeded_data(target: &Target) {
    let stats = target
        .call(&target.read_token, "library_stats", json!({}))
        .await
        .unwrap();
    assert_eq!(stats["tracks"], json!(1), "stats: {stats}");
    let page = target
        .call(
            &target.read_token,
            "query_tracks",
            json!({"query":SEEDED_TITLE,"limit":5}),
        )
        .await
        .unwrap();
    let text = page.to_string();
    assert!(text.contains(SEEDED_TITLE), "query_tracks result: {text}");
    assert!(text.contains(SEEDED_ARTIST), "query_tracks result: {text}");
    let capabilities = target
        .call(&target.read_token, "get_capabilities", json!({}))
        .await
        .unwrap();
    assert_eq!(capabilities["credentialScope"], json!("read"));
}

async fn playlist_count(target: &Target) -> u64 {
    target
        .call(&target.full_token, "library_stats", json!({}))
        .await
        .unwrap()["playlists"]
        .as_u64()
        .unwrap()
}

async fn control_call_with_dry_run(target: &Target) {
    let before = playlist_count(target).await;
    let preview = target
        .call_with(
            &target.full_token,
            json!({"name":"create_playlist","arguments":{"name":"Dry Run List"},"dryRun":true}),
        )
        .await
        .unwrap();
    assert!(
        preview.to_string().contains("Dry Run List"),
        "preview: {preview}"
    );
    assert_eq!(
        playlist_count(target).await,
        before,
        "dryRun must not write"
    );
    // Read-only tools do not support dryRun.
    let refused = target
        .call_with(
            &target.full_token,
            json!({"name":"library_stats","arguments":{},"dryRun":true}),
        )
        .await;
    assert_eq!(refused.unwrap_err(), "UNSUPPORTED");
    let malformed = target
        .call_with(
            &target.full_token,
            json!({"name":"create_playlist","arguments":{"name":"x"},"dryRun":"yes"}),
        )
        .await;
    assert_eq!(malformed.unwrap_err(), "INVALID_ARGUMENT");
}

async fn ui_only_tool_is_unsupported(target: &Target) {
    if !target.headless {
        return;
    }
    let outcome = target
        .call(
            &target.full_token,
            "navigate_ui",
            json!({"route":"library"}),
        )
        .await;
    assert_eq!(outcome.unwrap_err(), "UNSUPPORTED");
    let unknown = target
        .call(&target.full_token, "no_such_tool_exists", json!({}))
        .await;
    assert_eq!(unknown.unwrap_err(), "UNKNOWN_TOOL");
}

async fn authentication_and_read_token_scope(target: &Target) {
    let body = json!({"name":"library_stats","arguments":{}});
    let (status, _) = target.call_raw(None, body.clone()).await;
    assert_eq!(status, 401, "no token");
    let (status, _) = target.call_raw(Some("not-the-token"), body.clone()).await;
    assert_eq!(status, 401, "wrong token");
    let (status, _) = target.get("/v1/tools", None).await;
    assert_eq!(status, 401, "anonymous listing");
    // A foreign browser origin is refused even with a valid token.
    let response = reqwest::Client::new()
        .post(format!("{}/v1/call", target.base))
        .bearer_auth(&target.full_token)
        .header("Origin", "https://evil.example")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401, "foreign origin");

    // Read token: reads pass, control/manage are denied, private fields too.
    assert!(target
        .call(&target.read_token, "library_stats", json!({}))
        .await
        .is_ok());
    for (tool, arguments) in [
        ("create_playlist", json!({"name":"Denied"})),
        ("query_tracks", json!({"fields":["id","localPath"]})),
    ] {
        let outcome = target.call(&target.read_token, tool, arguments).await;
        assert_eq!(outcome.unwrap_err(), "TOKEN_SCOPE_DENIED", "{tool}");
    }
    // Control calls are audited.
    let audit = target
        .call(&target.full_token, "get_automation_audit", json!({}))
        .await
        .unwrap();
    assert!(
        audit["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["tool"] == "create_playlist"),
        "audit: {audit}"
    );
}

async fn events_follow_a_mutation(target: &Target) {
    let response = Target::client()
        .get(format!(
            "{}/v1/events?names=automation-library-changed",
            target.base
        ))
        .bearer_auth(&target.read_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let content_type = response.headers()["content-type"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );
    // The stream is live before the mutation (headers are sent on subscribe).
    let mut stream = response.bytes_stream();
    let created = target
        .call(
            &target.full_token,
            "create_playlist",
            json!({"name":"Event List"}),
        )
        .await
        .unwrap();
    assert!(created["playlistId"].is_string());
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !seen.contains("automation-library-changed") {
        let chunk = tokio::time::timeout_at(deadline, stream.next())
            .await
            .expect("event within 10 s")
            .expect("stream open")
            .unwrap();
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(seen.contains("data:"), "SSE framing: {seen}");
    let (status, _) = target.get("/v1/events", None).await;
    assert_eq!(status, 401, "anonymous events");
}

async fn wait_for_tool(target: &Target) {
    // Nothing is analysing in a seeded library: matches at once.
    let idle = target
        .call(
            &target.read_token,
            "wait_for",
            json!({"condition":{"type":"analysisIdle"},"timeoutMs":2000}),
        )
        .await
        .unwrap();
    assert_eq!(idle["matched"], true, "{idle}");
    assert_eq!(idle["state"]["idle"], true);
    // Nothing is playing: the wait times out within its bound.
    let timed_out = target
        .call(
            &target.full_token,
            "wait_for",
            json!({"condition":{"type":"playbackState","state":"playing"},"timeoutMs":100}),
        )
        .await
        .unwrap();
    assert_eq!(timed_out["matched"], false, "{timed_out}");
    assert_eq!(timed_out["timedOut"], true);
    let invalid = target
        .call(
            &target.full_token,
            "wait_for",
            json!({"condition":{"type":"analysisIdle"},"timeoutMs":60001}),
        )
        .await;
    assert_eq!(invalid.unwrap_err(), "INVALID_ARGUMENT");
}
