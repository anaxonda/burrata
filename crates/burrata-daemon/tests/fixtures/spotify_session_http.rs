//! Test-only Spotify HTTP responses for an isolated provider-session replay.
use burrata_provider_session::http::{Http, HttpRequest, HttpResponse};
use serde_json::{json, Value};
use std::sync::Mutex;

pub(crate) const COOKIE: &str = "sp_dc=AQDabcdefghijklmnopqrstuvwxyz0123456789";
const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

/// Spotify answers; `token_status` picks what the token service says.
pub(crate) struct Spotify {
    pub(crate) token_status: Mutex<u16>,
    pub(crate) calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Http for Spotify {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        self.calls.lock().unwrap().push(request.url.clone());
        let ok = |body: Value| {
            Ok(HttpResponse {
                retry_after: None,
                status: 200,
                body: body.to_string().into_bytes(),
            })
        };
        if request.url.contains("api.github.com/gists") {
            let entries = json!([{"s": RFC_SECRET, "v": 7}]).to_string();
            return ok(json!({"files": {"a.json": {"content": entries}}}));
        }
        if request.url.contains("spotify-gql-hashes") {
            return Ok(HttpResponse {
                retry_after: None,
                status: 404,
                body: Vec::new(),
            });
        }
        if request.url.contains("/api/server-time") {
            return ok(json!({"serverTime": 59}));
        }
        if request.url.contains("/api/token") {
            let status = *self.token_status.lock().unwrap();
            return Ok(HttpResponse {
                retry_after: None,
                status,
                body: json!({"accessToken": "BQDfaketoken1234567890"})
                    .to_string()
                    .into_bytes(),
            });
        }
        if request.url.contains("pathfinder") {
            let body =
                String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
            if body.contains("libraryV3") {
                return ok(
                    json!({"data": {"me": {"libraryV3": {"totalCount": 1, "items": [{"item": {
                    "__typename": "PlaylistResponseWrapper",
                    "data": {"uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", "name": "Concertos",
                             "ownerV2": {"data": {"uri": "spotify:user:31abcdefg", "name": "Me"}},
                             "attributes": [{"key": "totalcount", "value": "12"}]}}}]}}}}),
                );
            }
            return ok(json!({"data": {"me": {"profile": {"uri": "spotify:user:31abcdefg"}}}}));
        }
        if request.url == "https://api.spotify.com/v1/me/playlists" {
            return ok(json!({"id": "AAAAAAAAAAAAAAAAAAAAAA"}));
        }
        if request
            .url
            .starts_with("https://api.spotify.com/v1/playlists/")
        {
            return ok(
                json!({"id": "AAAAAAAAAAAAAAAAAAAAAA", "owner": {"id": "31abcdefg"},
                "name": "Burrata verification", "public": false, "collaborative": false,
                "tracks": {"total": 0, "items": [], "next": null}}),
            );
        }
        Err(format!("unexpected request {}", request.url))
    }
}
