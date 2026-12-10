//! DNS provider API for ACME DNS-01 (chain step a). Providers sit behind
//! [`DnsProvider`]; Cloudflare is the first. The API token never appears in
//! logs, errors or `Debug` output.
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

#[async_trait]
pub trait DnsProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// Create a TXT record; returns an opaque id for [`DnsProvider::remove_txt`].
    async fn add_txt(&self, fqdn: &str, value: &str) -> Result<String, String>;
    async fn remove_txt(&self, fqdn: &str, record_id: &str) -> Result<(), String>;
}

/// Provider names `dnsProvider` may take in daemon.json.
pub const PROVIDERS: &[&str] = &["cloudflare"];

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";

/// Build a provider. `api_base` overrides the endpoint (tests only).
pub fn provider(
    name: &str,
    token: String,
    zone_id: Option<String>,
    api_base: Option<String>,
) -> Result<Arc<dyn DnsProvider>, String> {
    match name {
        "cloudflare" => Ok(Arc::new(Cloudflare::new(token, zone_id, api_base)?)),
        other => Err(format!(
            "unknown dnsProvider {other:?} (supported: {})",
            PROVIDERS.join(", ")
        )),
    }
}

pub struct Cloudflare {
    client: reqwest::Client,
    base: String,
    token: String,
    zone_id: Option<String>,
}

impl std::fmt::Debug for Cloudflare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cloudflare")
            .field("base", &self.base)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl Cloudflare {
    pub fn new(
        token: String,
        zone_id: Option<String>,
        api_base: Option<String>,
    ) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|error| format!("cannot build the DNS client: {error}"))?;
        Ok(Self {
            client,
            base: api_base
                .unwrap_or_else(|| CLOUDFLARE_API.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            token,
            zone_id,
        })
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        // reqwest errors can embed the URL but never the Authorization header.
        let response = request
            .send()
            .await
            .map_err(|error| format!("Cloudflare request failed: {}", error.without_url()))?;
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .map_err(|_| format!("Cloudflare answered {status} without JSON"))?;
        if !status.is_success() || value["success"] != json!(true) {
            let message = value["errors"][0]["message"]
                .as_str()
                .unwrap_or("unknown error");
            return Err(format!(
                "Cloudflare refused the request ({status}): {message}"
            ));
        }
        Ok(value)
    }

    /// The zone holding `fqdn`: the configured id, else the longest suffix of
    /// the name that Cloudflare lists as a zone.
    async fn zone_for(&self, fqdn: &str) -> Result<String, String> {
        if let Some(id) = &self.zone_id {
            return Ok(id.clone());
        }
        for candidate in zone_candidates(fqdn) {
            let reply = self
                .call(
                    reqwest::Method::GET,
                    &format!("/zones?name={candidate}&per_page=1"),
                    None,
                )
                .await?;
            if let Some(id) = reply["result"][0]["id"].as_str() {
                return Ok(id.to_owned());
            }
        }
        Err(format!(
            "no Cloudflare zone found for {fqdn}; check the token's zone access or set dnsZoneId"
        ))
    }
}

/// `_acme-challenge.a.example.com` -> the name itself, then each parent down
/// to the registrable-looking last two labels.
pub fn zone_candidates(fqdn: &str) -> Vec<String> {
    let labels: Vec<&str> = fqdn.trim_end_matches('.').split('.').collect();
    (0..labels.len().saturating_sub(1))
        .map(|start| labels[start..].join("."))
        .collect()
}

#[async_trait]
impl DnsProvider for Cloudflare {
    fn name(&self) -> &'static str {
        "cloudflare"
    }

    async fn add_txt(&self, fqdn: &str, value: &str) -> Result<String, String> {
        let zone = self.zone_for(fqdn).await?;
        let reply = self
            .call(
                reqwest::Method::POST,
                &format!("/zones/{zone}/dns_records"),
                Some(json!({"type":"TXT","name":fqdn,"content":value,"ttl":60})),
            )
            .await?;
        let id = reply["result"]["id"]
            .as_str()
            .ok_or("Cloudflare did not return a record id")?;
        Ok(format!("{zone}/{id}"))
    }

    async fn remove_txt(&self, _fqdn: &str, record_id: &str) -> Result<(), String> {
        let (zone, id) = record_id.split_once('/').ok_or("bad record id")?;
        self.call(
            reqwest::Method::DELETE,
            &format!("/zones/{zone}/dns_records/{id}"),
            None,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::{Path, State},
        http::HeaderMap,
        routing::{delete, get, post},
        Json, Router,
    };
    use std::sync::Mutex;

    #[test]
    fn zone_candidates_walk_up_to_two_labels() {
        assert_eq!(
            zone_candidates("_acme-challenge.home.example.com"),
            vec![
                "_acme-challenge.home.example.com",
                "home.example.com",
                "example.com"
            ]
        );
        assert_eq!(zone_candidates("example.com"), vec!["example.com"]);
    }

    #[test]
    fn unknown_provider_and_redacted_debug() {
        assert!(provider("route53", "t".into(), None, None).is_err());
        let cloudflare = Cloudflare::new("super-secret".into(), None, None).unwrap();
        assert!(!format!("{cloudflare:?}").contains("super-secret"));
    }

    #[derive(Default)]
    struct Seen {
        log: Mutex<Vec<String>>,
    }

    #[tokio::test]
    async fn cloudflare_adds_and_removes_a_txt_record_through_the_api() {
        let seen = Arc::new(Seen::default());
        let app =
            Router::new()
                .route(
                    "/zones",
                    get(
                        |State(seen): State<Arc<Seen>>,
                         headers: HeaderMap,
                         axum::extract::Query(q): axum::extract::Query<
                            std::collections::HashMap<String, String>,
                        >| async move {
                            assert_eq!(
                                headers.get("authorization").unwrap(),
                                "Bearer super-secret"
                            );
                            let name = q["name"].clone();
                            seen.log.lock().unwrap().push(format!("zone {name}"));
                            if name == "example.com" {
                                Json(json!({"success":true,"result":[{"id":"z1"}]}))
                            } else {
                                Json(json!({"success":true,"result":[]}))
                            }
                        },
                    ),
                )
                .route(
                    "/zones/{zone}/dns_records",
                    post(
                        |State(seen): State<Arc<Seen>>,
                         Path(zone): Path<String>,
                         Json(body): Json<Value>| async move {
                            seen.log
                                .lock()
                                .unwrap()
                                .push(format!("add {zone} {} {}", body["name"], body["content"]));
                            Json(json!({"success":true,"result":{"id":"r9"}}))
                        },
                    ),
                )
                .route(
                    "/zones/{zone}/dns_records/{id}",
                    delete(
                        |State(seen): State<Arc<Seen>>,
                         Path((zone, id)): Path<(String, String)>| async move {
                            seen.log.lock().unwrap().push(format!("del {zone} {id}"));
                            Json(json!({"success":true,"result":{"id":id}}))
                        },
                    ),
                )
                .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dns = provider("cloudflare", "super-secret".into(), None, Some(base)).unwrap();
        let id = dns
            .add_txt("_acme-challenge.home.example.com", "tokenvalue")
            .await
            .unwrap();
        assert_eq!(id, "z1/r9");
        dns.remove_txt("_acme-challenge.home.example.com", &id)
            .await
            .unwrap();
        let log = seen.log.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![
                "zone _acme-challenge.home.example.com",
                "zone home.example.com",
                "zone example.com",
                "add z1 \"_acme-challenge.home.example.com\" \"tokenvalue\"",
                "del z1 r9",
            ]
        );
    }

    #[tokio::test]
    async fn cloudflare_errors_do_not_leak_the_token() {
        let app = Router::new().route(
            "/zones",
            get(|| async {
                (
                    axum::http::StatusCode::FORBIDDEN,
                    Json(json!({"success":false,"errors":[{"message":"Authentication error"}]})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dns = provider("cloudflare", "super-secret".into(), None, Some(base)).unwrap();
        let error = dns
            .add_txt("_acme-challenge.example.com", "v")
            .await
            .unwrap_err();
        assert!(error.contains("Authentication error"));
        assert!(!error.contains("super-secret"));
    }
}
