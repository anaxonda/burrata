//! Bounded public release-edition history for an exact Discogs master.
use super::{trusted_discogs_release_entity, ArtistService, LIST_TTL};
use burrata_core::release_date::{normalize_release_date, ReleaseWindow};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

pub(super) const CACHE: &str = "artists.release-history.discogs.v1";
const PAGE_SIZE: u32 = 100;
const MAX_PAGES: u32 = 10;
const CURSOR_PREFIX: &str = "dmv1:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscogsHistoryError {
    InvalidRequest,
    Unavailable,
    InvalidResponse,
}

#[derive(Debug)]
pub struct DiscogsMasterVersionsRequest {
    master_id: String,
    page: u32,
}

impl DiscogsMasterVersionsRequest {
    pub fn new(
        master_id: &str,
        source_url: &str,
        cursor: Option<&str>,
    ) -> Result<Self, DiscogsHistoryError> {
        if decimal_id(master_id).is_none()
            || source_url.len() > 200
            || source_url.strip_prefix("https://www.discogs.com/master/") != Some(master_id)
            || trusted_discogs_release_entity(source_url, master_id).as_deref() != Some("master")
        {
            return Err(DiscogsHistoryError::InvalidRequest);
        }
        let page = match cursor {
            None => 1,
            Some(cursor) => cursor
                .strip_prefix(CURSOR_PREFIX)
                .and_then(|rest| rest.split_once(':'))
                .filter(|(id, _)| *id == master_id)
                .and_then(|(_, page)| decimal_id(page))
                .and_then(|page| u32::try_from(page).ok())
                .filter(|page| (2..=MAX_PAGES).contains(page))
                .ok_or(DiscogsHistoryError::InvalidRequest)?,
        };
        Ok(Self {
            master_id: master_id.to_owned(),
            page,
        })
    }

    fn cursor(&self, page: u32) -> String {
        format!("{CURSOR_PREFIX}{}:{page}", self.master_id)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscogsMasterVersion {
    id: String,
    title: String,
    year: Option<u32>,
    market: Option<String>,
    label: Option<String>,
    catalog_number: Option<String>,
    format: Option<String>,
    source_url: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscogsMasterVersions {
    items: Vec<DiscogsMasterVersion>,
    next_cursor: Option<String>,
    total: Option<u32>,
    partial: bool,
    #[serde(skip)]
    cacheable: bool,
}

impl ArtistService {
    pub async fn get_discogs_master_versions(
        &self,
        request: &DiscogsMasterVersionsRequest,
        token: &str,
    ) -> Result<DiscogsMasterVersions, DiscogsHistoryError> {
        let token = token.trim();
        if token.is_empty() || !burrata_store::storage::catalog_credentials_allowed() {
            return Err(DiscogsHistoryError::Unavailable);
        }
        #[cfg(not(any(test, feature = "test-support")))]
        if self.endpoints.discogs != super::DISCOGS {
            return Err(DiscogsHistoryError::Unavailable);
        }
        let master = &request.master_id;
        let page = request.page;
        let mut url = Url::parse(&format!(
            "{}/masters/{master}/versions",
            self.endpoints.discogs
        ))
        .map_err(|_| DiscogsHistoryError::Unavailable)?;
        url.query_pairs_mut()
            .append_pair("page", &page.to_string())
            .append_pair("per_page", &PAGE_SIZE.to_string())
            .append_pair("sort", "released")
            .append_pair("sort_order", "asc");
        let value = self
            .get_json_with_cache_check(
                CACHE,
                &format!("{master}:{page}"),
                url,
                LIST_TTL,
                Some(token),
                |value| parse_page(request, value).is_ok_and(|result| result.cacheable),
            )
            .await
            .map_err(|_| DiscogsHistoryError::Unavailable)?;
        if !burrata_store::storage::catalog_credentials_allowed() {
            return Err(DiscogsHistoryError::Unavailable);
        }
        parse_page(request, &value)
    }
}

fn decimal_id(value: &str) -> Option<u64> {
    if value.len() > 20 {
        return None;
    }
    let id = value.parse::<u64>().ok()?;
    (id != 0 && id.to_string() == value).then_some(id)
}

fn provider_text(value: &Value, max: usize) -> Option<String> {
    let value = value.as_str()?.trim();
    (!value.is_empty()
        && value.len() <= max
        && !value.eq_ignore_ascii_case("unknown")
        && value != "0000"
        && !value.chars().any(char::is_control))
    .then(|| value.to_owned())
}

fn reported_year(value: &Value) -> Option<u32> {
    if let Some(year) = value.as_u64() {
        return (1..=9999).contains(&year).then_some(year as u32);
    }
    let value = value.as_str()?.trim();
    if value.len() > 128 {
        return None;
    }
    let normalized = normalize_release_date(value)?;
    let year = normalized.get(..4)?;
    let period = ReleaseWindow::parse(Some(year), Some(year)).ok()??;
    period
        .matches(Some(&normalized))
        .then_some(period.first / 10000)
}

fn parse_version(value: &Value) -> Option<DiscogsMasterVersion> {
    let id = value["id"]
        .as_u64()
        .filter(|id| *id > 0)
        .or_else(|| decimal_id(value["id"].as_str()?))?
        .to_string();
    Some(DiscogsMasterVersion {
        title: provider_text(&value["title"], 512)?,
        year: reported_year(&value["released"]).or_else(|| reported_year(&value["year"])),
        market: provider_text(&value["country"], 160),
        label: provider_text(&value["label"], 256),
        catalog_number: provider_text(&value["catno"], 160),
        format: provider_text(&value["format"], 256),
        source_url: format!("https://www.discogs.com/release/{id}"),
        id,
    })
}

fn parse_page(
    request: &DiscogsMasterVersionsRequest,
    value: &Value,
) -> Result<DiscogsMasterVersions, DiscogsHistoryError> {
    let page = request.page;
    let raw = value["versions"]
        .as_array()
        .ok_or(DiscogsHistoryError::InvalidResponse)?;
    let pagination = &value["pagination"];
    let echoed = pagination["page"].as_u64();
    if echoed.is_some_and(|actual| actual != u64::from(page)) {
        return Err(DiscogsHistoryError::InvalidResponse);
    }
    let total = pagination["items"]
        .as_u64()
        .and_then(|total| u32::try_from(total).ok());
    let per_page = pagination["per_page"]
        .as_u64()
        .and_then(|limit| u32::try_from(limit).ok())
        .filter(|limit| (1..=PAGE_SIZE).contains(limit));
    let pages = pagination["pages"].as_u64();
    let counted_pages = total
        .zip(per_page)
        .map(|(total, limit)| u64::from(total.div_ceil(limit).max(1)));
    // Discogs may describe an empty master as having zero pages or one.
    let reported_pages = pages.map(|pages| {
        if pages == 0 && total == Some(0) {
            1
        } else {
            pages
        }
    });
    let more = reported_pages
        .into_iter()
        .chain(counted_pages)
        .any(|limit| u64::from(page) < limit);
    let expected = total
        .zip(per_page)
        .map(|(total, limit)| total.saturating_sub((page - 1) * limit).min(limit) as usize);
    let mut seen = HashSet::new();
    let items: Vec<_> = raw
        .iter()
        .take(PAGE_SIZE as usize)
        .filter_map(parse_version)
        .filter(|item| seen.insert(item.id.clone()))
        .collect();
    let malformed = raw.len() != items.len()
        || echoed.is_none()
        || total.is_none()
        || per_page.is_none()
        || reported_pages != counted_pages
        || reported_pages
            .or(counted_pages)
            .is_some_and(|pages| u64::from(page) > pages)
        || expected.is_some_and(|expected| raw.len() != expected);
    Ok(DiscogsMasterVersions {
        items,
        next_cursor: (more && page < MAX_PAGES).then(|| request.cursor(page + 1)),
        total,
        partial: malformed || (more && page == MAX_PAGES),
        cacheable: !malformed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MASTER: &str = "https://www.discogs.com/master/481";

    #[test]
    fn requires_an_exact_master_and_binds_the_cursor_to_it() {
        assert_eq!(
            DiscogsMasterVersionsRequest::new("481", MASTER, None)
                .unwrap()
                .page,
            1
        );
        assert_eq!(
            DiscogsMasterVersionsRequest::new("481", MASTER, Some("dmv1:481:10"))
                .unwrap()
                .page,
            10
        );
        for (id, url) in [
            ("482", MASTER),
            ("0481", "https://www.discogs.com/master/0481"),
            (
                "18446744073709551616",
                "https://www.discogs.com/master/18446744073709551616",
            ),
            ("481", "https://www.discogs.com/release/481"),
            ("481", "https://api.discogs.com/master/481"),
            ("481", "http://www.discogs.com/master/481"),
            ("481", "https://www.discogs.com.evil.invalid/master/481"),
            ("481", "https://name@www.discogs.com/master/481"),
            ("481", "https://www.discogs.com/master/481?anything"),
            ("481", "https://www.discogs.com/master/481#anything"),
            ("481", "https://www.discogs.com/ignored/../master/481"),
        ] {
            assert!(
                DiscogsMasterVersionsRequest::new(id, url, None).is_err(),
                "{id} {url}"
            );
        }
        for cursor in [
            "",
            "dmv1:482:2",
            "dmv1:481:1",
            "dmv1:481:02",
            "dmv1:481:11",
            "dmv1:481:2:3",
            "https://www.discogs.com/master/481",
        ] {
            assert!(
                DiscogsMasterVersionsRequest::new("481", MASTER, Some(cursor)).is_err(),
                "{cursor}"
            );
        }
    }

    #[test]
    fn recognizes_years_without_inventing_unknown_or_impossible_release_dates() {
        for date in [
            "1968",
            "1968-02",
            "1968-02-29",
            "1968-02-00",
            "1968-00-00",
            "1968-12-31T23:00:00-05:00",
            "19680229",
        ] {
            assert_eq!(reported_year(&json!(date)), Some(1968), "{date}");
        }
        for date in [
            "0000",
            "0000-00-00",
            "2023-02-29",
            "1968-02-30",
            "1968-13",
            "1968-00-23",
            "1968-01-01T30:41:30Z",
            "1968 circa",
            "Unknown",
            "",
        ] {
            assert_eq!(reported_year(&json!(date)), None, "{date}");
        }
        assert_eq!(reported_year(&json!(1971)), Some(1971));
        assert_eq!(reported_year(&json!(0)), None);
        assert_eq!(reported_year(&json!(10000)), None);
    }

    #[test]
    fn editions_preserve_order_and_known_fields_with_canonical_public_links() {
        let request = DiscogsMasterVersionsRequest::new("481", MASTER, None).unwrap();
        let first = json!({"id":987,"title":" The early issue ","released":"1968-02-00",
            "country":"UK","label":"Label","catno":"ABC-14","format":"Vinyl, LP",
            "resource_url":"https://other.invalid/private","uri":"https://other.invalid/release"
        });
        let second = json!({"id":"984","title":"Later pressing","released":"unknown","year":1988,
            "country":"Unknown","label":"0000","catno":"", "format":["LP"]});
        let pagination = json!({"page":1,"pages":2,"per_page":2,"items":3,
            "urls":{"next":"https://other.invalid/account"}});
        let result = parse_page(
            &request,
            &json!({"pagination":pagination,"versions":[first,second]}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({
                "items":[
                    {"id":"987","title":"The early issue","year":1968,"market":"UK","label":"Label",
                        "catalogNumber":"ABC-14","format":"Vinyl, LP","sourceUrl":"https://www.discogs.com/release/987"},
                    {"id":"984","title":"Later pressing","year":1988,"market":null,"label":null,
                        "catalogNumber":null,"format":null,"sourceUrl":"https://www.discogs.com/release/984"}
                ],"nextCursor":"dmv1:481:2","total":3,"partial":false
            })
        );
    }

    #[test]
    fn reports_dropped_rows_and_coverage_limits_without_extending_the_cursor() {
        let request =
            DiscogsMasterVersionsRequest::new("481", MASTER, Some("dmv1:481:10")).unwrap();
        let edition = json!({"id":987,"title":"Release"});
        let page = parse_page(
            &request,
            &json!({
                "pagination":{"page":10,"pages":11,"per_page":1,"items":11},"versions":[edition]
            }),
        )
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.total, Some(11));
        assert!(page.partial && page.next_cursor.is_none());
        assert!(page.cacheable);

        let request = DiscogsMasterVersionsRequest::new("481", MASTER, None).unwrap();
        let page = parse_page(
            &request,
            &json!({
                "pagination":{"page":1,"pages":1,"per_page":4,"items":4},
                "versions":[edition,edition,{"id":42,"title":" "},{"id":"04","title":"Release"}]
            }),
        )
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(page.partial);
        assert!(!page.cacheable);
        let empty = parse_page(
            &request,
            &json!({
                "pagination":{"page":1,"pages":0,"per_page":100,"items":0},"versions":[]
            }),
        )
        .unwrap();
        assert!(!empty.partial && empty.items.is_empty() && empty.next_cursor.is_none());
        assert!(parse_page(&request, &json!({"pagination":{"page":2},"versions":[]})).is_err());
        assert!(parse_page(&request, &json!({"pagination":{"page":1},"versions":{}})).is_err());
    }

    #[tokio::test]
    async fn invalid_cached_and_live_history_pages_do_not_block_retry() {
        use axum::{routing::get, Json, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        let app = Router::new().route(
            "/masters/481/versions",
            get(move || async move {
                if count.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Json(json!({"pagination":{"page":1},"versions":{}}));
                }
                Json(json!({
                    "pagination":{"page":1,"pages":1,"per_page":100,"items":1},
                    "versions":[{"id":987,"title":"Release"}]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let stale = json!({"pagination":{"page":2},"versions":[{"id":900,"title":"Wrong page"}]});
        store
            .set_provider_cache(CACHE, "481:1", &stale, LIST_TTL)
            .unwrap();
        let mut artists = ArtistService::new(Arc::clone(&store)).unwrap();
        artists.use_artist_fixture_endpoints(&origin);
        let request = DiscogsMasterVersionsRequest::new("481", MASTER, None).unwrap();
        let token = "fixture-fake-token";

        assert!(matches!(
            artists.get_discogs_master_versions(&request, token).await,
            Err(DiscogsHistoryError::InvalidResponse)
        ));
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        assert_eq!(
            store.get_provider_cache(CACHE, "481:1").unwrap(),
            Some(stale)
        );
        for _ in 0..2 {
            let versions = artists
                .get_discogs_master_versions(&request, token)
                .await
                .unwrap();
            assert_eq!(versions.items[0].id, "987");
            assert!(!versions.partial);
        }
        assert_eq!(requests.load(Ordering::Relaxed), 2);
        server.abort();
    }

    #[tokio::test]
    async fn requests_only_one_fixed_official_path_and_blocks_a_revoked_guest_cache_read() {
        use axum::{
            extract::OriginalUri, http::HeaderMap, response::Redirect, routing::get, Json, Router,
        };
        use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };

        let followed = Arc::new(AtomicBool::new(false));
        let probe = Arc::clone(&followed);
        let app = Router::new()
            .route(
                "/masters/481/versions",
                get(
                    |OriginalUri(uri): OriginalUri, headers: HeaderMap| async move {
                        assert_eq!(
                            uri.query(),
                            Some("page=2&per_page=100&sort=released&sort_order=asc")
                        );
                        assert_eq!(
                            headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok()),
                            Some("Discogs token=fixture-fake-token")
                        );
                        Json(json!({"versions":[{"id":987,"title":"Release"}],
                "pagination":{"page":2,"pages":2,"per_page":100,"items":101}}))
                    },
                ),
            )
            .route(
                "/masters/482/versions",
                get(|| async { Redirect::temporary("/credential-probe") }),
            )
            .route(
                "/credential-probe",
                get(move || async move { probe.store(true, Ordering::Relaxed) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut artists = ArtistService::new(store).unwrap();
        artists.use_artist_fixture_endpoints(&origin);
        let request = DiscogsMasterVersionsRequest::new("481", MASTER, Some("dmv1:481:2")).unwrap();
        let token = "fixture-fake-token";
        let covered = artists
            .get_discogs_master_versions(&request, token)
            .await
            .unwrap();
        assert_eq!(covered.items[0].id, "987");
        assert!(covered.next_cursor.is_none() && !covered.partial);
        let redirect =
            DiscogsMasterVersionsRequest::new("482", "https://www.discogs.com/master/482", None)
                .unwrap();
        assert!(matches!(
            artists.get_discogs_master_versions(&redirect, token).await,
            Err(DiscogsHistoryError::Unavailable)
        ));
        assert!(!followed.load(Ordering::Relaxed));
        server.abort();
        let allowed = Arc::new(AtomicBool::new(true));
        let grant = Arc::clone(&allowed);
        let guest = GuestSearchScope {
            catalog_access: Some(Arc::new(move || grant.load(Ordering::Relaxed))),
            ..Default::default()
        };
        GUEST_CALLER
            .scope(guest, async {
                assert!(artists
                    .get_discogs_master_versions(&request, token)
                    .await
                    .is_ok());
                allowed.store(false, Ordering::Relaxed);
                assert!(matches!(
                    artists.get_discogs_master_versions(&request, token).await,
                    Err(DiscogsHistoryError::Unavailable)
                ));
            })
            .await;
    }
}
