//! Anonymous public YouTube playlist and channel search.
//!
//! Playlists and channels are found through the public InnerTube WEB search with the playlist and channel type
//! filters (`EgIQAw==` and `EgIQAg==`, the same filters yt-dlp uses). No sign-in, cookies or browser companion are
//! needed, so every host (desktop, daemon, Android) offers these kinds from the one implementation. A signed-in
//! session still takes precedence in `discovery` because it can see the account's own catalog.

use reqwest::{header, Client};
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Duration};

const SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
const CLIENT_VERSION: &str = "2.20260623.01.00";
const PLAYLIST_PARAMS: &str = "EgIQAw==";
const CHANNEL_PARAMS: &str = "EgIQAg==";
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_ROWS: usize = 30;
const REQUEST_BUDGET: Duration = Duration::from_secs(6);
const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131 Safari/537.36";

#[cfg(test)]
pub(crate) static TEST_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[cfg(test)]
pub(crate) static TEST_ENDPOINT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn endpoint() -> String {
    #[cfg(test)]
    if let Some(url) = TEST_ENDPOINT.lock().unwrap().clone() {
        return url;
    }
    SEARCH_URL.to_owned()
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let builder = Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(REQUEST_BUDGET)
                .timeout(REQUEST_BUDGET)
                .user_agent(USER_AGENT);
            #[cfg(not(test))]
            let builder = builder.https_only(true);
            builder.build().ok()
        })
        .as_ref()
        .ok_or_else(|| "YouTube search client unavailable".to_owned())
}

pub fn supports_kind(kind: &str) -> bool {
    matches!(kind, "playlist" | "channel")
}

/// One page of public results as the normalized catalog shape (`items`, `nextCursor`). No paging: the first
/// InnerTube page (about twenty rows) is returned and `nextCursor` is null.
pub async fn search(query: &str, kind: &str) -> Result<Value, String> {
    let params = match kind {
        "playlist" => PLAYLIST_PARAMS,
        "channel" => CHANNEL_PARAMS,
        _ => return Err("Unsupported YouTube search type".into()),
    };
    let query = query.trim();
    if query.is_empty() || query.len() > 256 {
        return Err("Search text must contain 1–256 characters".into());
    }
    let body = json!({
        "context": {"client": {"clientName": "WEB", "clientVersion": CLIENT_VERSION, "hl": "en", "gl": "US"}},
        "query": query,
        "params": params
    });
    crate::diagnostic_metrics::record_http_send_attempt();
    let mut response = client()?
        .post(endpoint())
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header(header::ORIGIN, "https://www.youtube.com")
        .header(header::REFERER, "https://www.youtube.com/")
        .json(&body)
        .send()
        .await
        .map_err(|_| "YouTube search could not be reached".to_owned())?;
    if !response.status().is_success() {
        return Err("YouTube search returned an error".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "YouTube search response could not be read".to_owned())?
    {
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err("YouTube search response is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "YouTube search returned an invalid response".to_owned())?;
    Ok(
        json!({"provider": "youtube", "accountId": Value::Null, "items": parse_items(&value, kind), "nextCursor": Value::Null}),
    )
}

fn text(value: &Value) -> Option<String> {
    value["simpleText"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| value["content"].as_str().map(str::to_owned))
        .or_else(|| {
            let runs = value["runs"].as_array()?;
            Some(
                runs.iter()
                    .filter_map(|run| run["text"].as_str())
                    .collect::<String>(),
            )
        })
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn thumbnail(value: &Value) -> Option<String> {
    let url = value["thumbnails"].as_array()?.last()?["url"].as_str()?;
    let url = if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        url.to_owned()
    };
    url.starts_with("https://").then_some(url)
}

fn walk<'a>(value: &'a Value, found: &mut Vec<&'a Value>, depth: usize) {
    if depth > 12 || found.len() >= 200 {
        return;
    }
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "playlistRenderer" | "channelRenderer" | "lockupViewModel"
                ) {
                    found.push(value);
                    break;
                }
                walk(child, found, depth + 1);
            }
        }
        Value::Array(items) => items.iter().for_each(|child| walk(child, found, depth + 1)),
        _ => {}
    }
}

/// Parses InnerTube search JSON into catalog rows of the requested kind, validated by the shared catalog normalizer.
pub fn parse_items(response: &Value, kind: &str) -> Vec<Value> {
    let mut holders = Vec::new();
    walk(&response["contents"], &mut holders, 0);
    let mut items = Vec::new();
    for holder in holders {
        let row = match kind {
            "playlist" => playlist_row(holder),
            "channel" => channel_row(holder),
            _ => None,
        };
        if let Some(row) = row.and_then(|row| {
            crate::remote_playlists::normalize_catalog_item(&row, "youtube", kind).ok()
        }) {
            if !items
                .iter()
                .any(|existing: &Value| existing["id"] == row["id"])
            {
                items.push(row);
            }
        }
        if items.len() >= MAX_ROWS {
            break;
        }
    }
    items
}

fn playlist_row(holder: &Value) -> Option<Value> {
    let (id, title, subtitle, art, total) = if let Some(r) = holder.get("playlistRenderer") {
        let thumbs = r["thumbnails"]
            .as_array()
            .and_then(|list| list.first())
            .map(|t| thumbnail(t))
            .unwrap_or(None)
            .or_else(|| thumbnail(&r["thumbnail"]));
        (
            r["playlistId"].as_str()?.to_owned(),
            text(&r["title"])?,
            text(&r["shortBylineText"]).or_else(|| text(&r["longBylineText"])),
            thumbs,
            text(&r["videoCount"]).or_else(|| r["videoCount"].as_str().map(str::to_owned)),
        )
    } else {
        let r = holder.get("lockupViewModel")?;
        if r["contentType"].as_str() != Some("LOCKUP_CONTENT_TYPE_PLAYLIST") {
            return None;
        }
        let meta = &r["metadata"]["lockupMetadataViewModel"];
        let subtitle = meta["metadata"]["contentMetadataViewModel"]["metadataRows"][0]
            ["metadataParts"][0]["text"]["content"]
            .as_str()
            .map(str::to_owned);
        let art = r["contentImage"]["collectionThumbnailViewModel"]["primaryThumbnail"]
            ["thumbnailViewModel"]["image"]["sources"]
            .as_array()
            .and_then(|sources| sources.last())
            .and_then(|source| source["url"].as_str())
            .filter(|url| url.starts_with("https://"))
            .map(str::to_owned);
        (
            r["contentId"].as_str()?.to_owned(),
            text(&meta["title"])?,
            subtitle,
            art,
            None,
        )
    };
    let url = format!("https://www.youtube.com/playlist?list={id}");
    let total_count = total.as_deref().and_then(|value| {
        value
            .replace(',', "")
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<u64>().ok())
    });
    let mut data = json!({"id": id, "title": title, "url": url});
    if let Some(owner) = &subtitle {
        data["ownerName"] = json!(owner);
    }
    if let Some(total) = total_count {
        data["total"] = json!(total);
    }
    if let Some(art) = &art {
        data["artworkUrl"] = json!(art);
    }
    Some(
        json!({"id": id, "title": title, "url": url, "subtitle": subtitle, "artworkUrl": art, "data": data}),
    )
}

fn channel_row(holder: &Value) -> Option<Value> {
    let r = holder.get("channelRenderer")?;
    let id = r["channelId"].as_str()?.to_owned();
    let title = text(&r["title"])?;
    let subtitle = text(&r["subscriberCountText"]).or_else(|| text(&r["videoCountText"]));
    let art = thumbnail(&r["thumbnail"]);
    let url = format!("https://www.youtube.com/channel/{id}");
    let mut data = json!({"id": id, "name": title, "title": title, "url": url});
    if let Some(art) = &art {
        data["artworkUrl"] = json!(art);
    }
    if let Some(description) = text(&r["descriptionSnippet"]) {
        data["description"] = json!(description);
    }
    Some(
        json!({"id": id, "title": title, "url": url, "subtitle": subtitle, "artworkUrl": art, "data": data}),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Shape of a public InnerTube playlist-filtered answer (recorded structure, fixture values).
    pub(crate) fn playlist_fixture() -> Value {
        json!({"contents": {"twoColumnSearchResultsRenderer": {"primaryContents": {"sectionListRenderer": {"contents": [
            {"itemSectionRenderer": {"contents": [
                {"playlistRenderer": {
                    "playlistId": "PLfixture0000000000000000000000001",
                    "title": {"simpleText": "Fixture Mix"},
                    "shortBylineText": {"runs": [{"text": "Fixture Channel"}]},
                    "videoCount": "42",
                    "thumbnails": [{"thumbnails": [{"url": "https://i.ytimg.com/vi/aaaaaaaaaaa/default.jpg"}]}]
                }},
                {"lockupViewModel": {
                    "contentId": "PLfixture0000000000000000000000002",
                    "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST",
                    "metadata": {"lockupMetadataViewModel": {"title": {"content": "Second Fixture"}}}
                }},
                {"lockupViewModel": {"contentId": "ignored", "contentType": "LOCKUP_CONTENT_TYPE_VIDEO", "metadata": {"lockupMetadataViewModel": {"title": {"content": "Video"}}}}},
                {"playlistRenderer": {"playlistId": "bad id with spaces", "title": {"simpleText": "Invalid"}}}
            ]}}
        ]}}}}})
    }

    pub(crate) fn channel_fixture() -> Value {
        json!({"contents": {"twoColumnSearchResultsRenderer": {"primaryContents": {"sectionListRenderer": {"contents": [
            {"itemSectionRenderer": {"contents": [
                {"channelRenderer": {
                    "channelId": "UCfixture0000000000000001",
                    "title": {"simpleText": "Fixture Channel"},
                    "subscriberCountText": {"simpleText": "1.2K subscribers"},
                    "thumbnail": {"thumbnails": [{"url": "//yt3.ggpht.com/fixture=s88"}]},
                    "descriptionSnippet": {"runs": [{"text": "Music "}, {"text": "videos"}]}
                }}
            ]}}
        ]}}}}})
    }

    /// A local fake InnerTube search endpoint answering the playlist and channel filters; returns (url, task).
    pub(crate) async fn serve_fixture(
        seen: std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use axum::{routing::post, Json, Router};
        let app = Router::new().route(
            "/search",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let seen = seen.clone();
                    async move {
                        let credentialed =
                            headers.contains_key("cookie") || headers.contains_key("authorization");
                        let params = body["params"].as_str().unwrap_or_default().to_owned();
                        seen.lock().unwrap().push((params.clone(), credentialed));
                        Json(if params == CHANNEL_PARAMS {
                            channel_fixture()
                        } else {
                            playlist_fixture()
                        })
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/search", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
        )
    }

    #[test]
    fn parses_playlist_rows_in_both_shapes_and_drops_invalid_ones() {
        let items = parse_items(&playlist_fixture(), "playlist");
        let ids: Vec<_> = items
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "PLfixture0000000000000000000000001",
                "PLfixture0000000000000000000000002"
            ]
        );
        assert_eq!(items[0]["title"], "Fixture Mix");
        assert_eq!(items[0]["subtitle"], "Fixture Channel");
        assert_eq!(
            items[0]["url"],
            "https://www.youtube.com/playlist?list=PLfixture0000000000000000000000001"
        );
        assert_eq!(items[0]["data"]["total"], 42);
    }

    #[test]
    fn parses_channel_rows() {
        let items = parse_items(&channel_fixture(), "channel");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "UCfixture0000000000000001");
        assert_eq!(items[0]["subtitle"], "1.2K subscribers");
        assert_eq!(
            items[0]["url"],
            "https://www.youtube.com/channel/UCfixture0000000000000001"
        );
        assert_eq!(items[0]["artworkUrl"], "https://yt3.ggpht.com/fixture=s88");
        assert!(parse_items(&channel_fixture(), "playlist").is_empty());
    }

    #[tokio::test]
    async fn search_posts_the_type_filter_without_credentials() {
        let _guard = TEST_GUARD.lock().await;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (url, task) = serve_fixture(seen.clone()).await;
        *TEST_ENDPOINT.lock().unwrap() = Some(url);
        let playlists = search("fixture", "playlist").await.unwrap();
        let channels = search("fixture", "channel").await.unwrap();
        *TEST_ENDPOINT.lock().unwrap() = None;
        task.abort();
        assert_eq!(playlists["items"].as_array().unwrap().len(), 2);
        assert_eq!(channels["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                (PLAYLIST_PARAMS.to_owned(), false),
                (CHANNEL_PARAMS.to_owned(), false)
            ]
        );
        assert!(search("", "playlist").await.is_err());
        assert!(search("x", "video").await.is_err());
    }
}
