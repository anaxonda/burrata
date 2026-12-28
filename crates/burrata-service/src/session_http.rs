//! The shared `Http` for provider-session verification (desktop, daemon and Android all use
//! this one): no redirects, no cookie jar, bounded bodies, per-request timeout.
use burrata_provider_session::http::{Http, HttpRequest, HttpResponse};

const MAX_BODY: usize = 2 * 1024 * 1024;
const DESKTOP_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub struct ReqwestHttp {
    client: reqwest::Client,
}

impl ReqwestHttp {
    pub fn new() -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            // Spotify and YouTube answer "client not allowed" to unknown agents; they get a desktop browser's.
            .user_agent(DESKTOP_USER_AGENT)
            .build()
            .map_err(|error| format!("could not build the HTTP client: {error}"))?;
        Ok(Self { client })
    }
}

#[async_trait::async_trait]
impl Http for ReqwestHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|_| "unsupported method".to_owned())?;
        let mut builder = self
            .client
            .request(method, &request.url)
            .timeout(request.timeout);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let mut response = builder
            .send()
            .await
            .map_err(|error| format!("request failed: {}", error.without_url()))?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.trim().parse().ok());
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("reading the answer failed: {}", error.without_url()))?
        {
            if body.len() + chunk.len() > MAX_BODY {
                return Err("the answer was larger than allowed".into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status,
            body,
            retry_after,
        })
    }
}
