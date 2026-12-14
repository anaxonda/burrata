//! Artwork for browsers: signed short-lived URLs (so `<img>` works without
//! custom headers) and cache fill, never arbitrary paths.
//!
//! A URL is `/v1/assets/artwork?key=K&exp=UNIX&sig=HEX` where `sig` is
//! HMAC-SHA256 over `K` and `exp` with a daemon-only secret
//! (`DATA_DIR/secrets/url-hmac`). It grants exactly that one cached image for
//! at most [`SIGNED_TTL`]; it cannot be re-targeted or extended.
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{path::Path, time::Duration};

pub const SIGNED_TTL: Duration = Duration::from_secs(60 * 60);
const CONTEXT: &str = "burrata-artwork-v1";
pub const MAX_KEY_LEN: usize = 2048;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, PartialEq, Eq)]
pub enum SignError {
    Expired,
    Invalid,
}

fn mac(secret: &[u8], key: &str, exp: u64) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(CONTEXT.as_bytes());
    mac.update(b"\n");
    mac.update(key.as_bytes());
    mac.update(b"\n");
    mac.update(exp.to_string().as_bytes());
    mac
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

pub fn signature(secret: &[u8], key: &str, exp: u64) -> String {
    hex(&mac(secret, key, exp).finalize().into_bytes())
}

/// The relative URL for `key`, valid until `now + SIGNED_TTL`.
pub fn signed_url(secret: &[u8], key: &str, now: u64) -> String {
    let exp = now + SIGNED_TTL.as_secs();
    let encoded: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
    format!(
        "/v1/assets/artwork?key={encoded}&exp={exp}&sig={}",
        signature(secret, key, exp)
    )
}

pub fn verify(secret: &[u8], key: &str, exp: u64, sig: &str, now: u64) -> Result<(), SignError> {
    let provided = unhex(sig).ok_or(SignError::Invalid)?;
    // Constant-time comparison happens inside `verify_slice`.
    mac(secret, key, exp)
        .verify_slice(&provided)
        .map_err(|_| SignError::Invalid)?;
    if exp < now {
        return Err(SignError::Expired);
    }
    // A valid signature never reaches further into the future than one TTL
    // (guards against a signer bug minting long-lived links).
    if exp > now + SIGNED_TTL.as_secs() + 60 {
        return Err(SignError::Invalid);
    }
    Ok(())
}

/// Embedded-art keys the UI uses for local files: `asset:<id>:<hash>`.
pub fn parse_asset_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("asset:")?;
    let (id, hash) = rest.split_once(':')?;
    (!id.is_empty() && !hash.is_empty() && !id.contains(':')).then_some((id, hash))
}

/// What a cache miss for `key` may be filled from.
#[derive(Debug, PartialEq, Eq)]
pub enum Source<'a> {
    Asset(&'a str, &'a str),
    Url(url::Url),
    Refused,
}

/// Asset keys are always allowed; http(s) URLs only when `allow_url_fetch`.
pub fn classify(key: &str, allow_url_fetch: bool) -> Source<'_> {
    if let Some((id, hash)) = parse_asset_key(key) {
        return Source::Asset(id, hash);
    }
    match url::Url::parse(key) {
        Ok(url) if allow_url_fetch && matches!(url.scheme(), "http" | "https") => Source::Url(url),
        _ => Source::Refused,
    }
}

/// Fill the cache for `key` when it is not cached yet. Only two sources are
/// ever read: the embedded art of a registered asset (found through the store
/// by id, hash-checked) and public `http(s)` URLs through the same pinned-DNS
/// fetcher the app uses, and only when `allow_url_fetch` (paired non-guest
/// callers at control tier or above). A `key` is never treated as a filesystem path.
pub async fn fill(
    store: &std::sync::Arc<burrata_store::storage::Store>,
    data_dir: &Path,
    key: &str,
    allow_url_fetch: bool,
) -> bool {
    let directory = data_dir.join("artwork");
    let source = classify(key, allow_url_fetch);
    if let Source::Asset(id, hash) = source {
        let lookup_store = store.clone();
        let id = id.to_owned();
        let asset = tokio::task::spawn_blocking(move || lookup_store.get_asset_by_id(&id))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        let Some(asset) = asset.filter(|asset| asset.hash == hash) else {
            return false;
        };
        // A granted-folder file has no filesystem path: read its picture (or a folder image) through the host.
        let saf_bytes = if asset
            .path
            .starts_with(burrata_service::saf_library::PATH_SCHEME)
        {
            let store = store.clone();
            let id = asset.id.clone();
            tokio::task::spawn_blocking(move || {
                let host = burrata_service::saf_library::host()?;
                let locator = store
                    .get_asset_locator(&id)
                    .ok()
                    .flatten()
                    .filter(|l| l.kind == "saf")?;
                burrata_service::saf_library::cover_art(host.as_ref(), &locator.locator)
            })
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        let bytes = match saf_bytes {
            Some(bytes) => bytes,
            None if asset
                .path
                .starts_with(burrata_service::saf_library::PATH_SCHEME) =>
            {
                return false
            }
            None => {
                let Ok(Some(bytes)) =
                    burrata_providers::media::embedded_artwork_for_asset(&asset).await
                else {
                    return false;
                };
                bytes
            }
        };
        let Ok(extension) = burrata_providers::media::artwork_extension(&bytes) else {
            return false;
        };
        return burrata_providers::artwork_cache::write(&directory, key, &bytes, extension).is_ok();
    }
    if !matches!(source, Source::Url(_)) {
        return false;
    }
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let Ok(_permit) = LIMIT.acquire().await else {
        return false;
    };
    matches!(
        tokio::time::timeout(
            Duration::from_secs(30),
            burrata_providers::artwork_cache::cache_url(&directory, key),
        )
        .await,
        Ok(Ok(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

    fn parts(url: &str) -> (String, u64, String) {
        let parsed = url::Url::parse(&format!("http://x{url}")).unwrap();
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        (
            q["key"].clone(),
            q["exp"].parse().unwrap(),
            q["sig"].clone(),
        )
    }

    #[test]
    fn a_signed_url_verifies_until_it_expires() {
        let now = 1_000_000;
        let (key, exp, sig) = parts(&signed_url(SECRET, "https://img.example/a b.jpg?x=1", now));
        assert_eq!(key, "https://img.example/a b.jpg?x=1");
        assert_eq!(exp, now + 3600);
        assert_eq!(verify(SECRET, &key, exp, &sig, now), Ok(()));
        assert_eq!(verify(SECRET, &key, exp, &sig, exp), Ok(()));
        assert_eq!(
            verify(SECRET, &key, exp, &sig, exp + 1),
            Err(SignError::Expired)
        );
    }

    #[test]
    fn tampering_with_key_expiry_or_signature_is_refused() {
        let now = 1_000_000;
        let (key, exp, sig) = parts(&signed_url(SECRET, "asset:1:abc", now));
        assert_eq!(
            verify(SECRET, "asset:2:abc", exp, &sig, now),
            Err(SignError::Invalid)
        );
        // Extending the lifetime changes the MAC input.
        assert_eq!(
            verify(SECRET, &key, exp + 86400, &sig, now),
            Err(SignError::Invalid)
        );
        let mut flipped = sig.clone();
        flipped.replace_range(0..1, if sig.starts_with('0') { "1" } else { "0" });
        assert_eq!(
            verify(SECRET, &key, exp, &flipped, now),
            Err(SignError::Invalid)
        );
        assert_eq!(
            verify(SECRET, &key, exp, "zz", now),
            Err(SignError::Invalid)
        );
        assert_eq!(verify(SECRET, &key, exp, "", now), Err(SignError::Invalid));
        assert_eq!(
            verify(b"another secret another secret!!", &key, exp, &sig, now),
            Err(SignError::Invalid)
        );
        // A correctly signed link for a far-future expiry is still refused.
        let far = now + 10 * 86400;
        assert_eq!(
            verify(SECRET, &key, far, &signature(SECRET, &key, far), now),
            Err(SignError::Invalid)
        );
    }

    #[test]
    fn only_privileged_callers_may_trigger_url_fetches() {
        let url = "https://img.example/a.jpg";
        assert_eq!(classify(url, false), Source::Refused);
        assert!(matches!(classify(url, true), Source::Url(_)));
        // Asset keys and non-http keys do not depend on the privilege.
        assert!(matches!(
            classify("asset:1:h", false),
            Source::Asset("1", "h")
        ));
        assert_eq!(classify("file:///etc/passwd", true), Source::Refused);
        assert_eq!(classify("/etc/passwd", true), Source::Refused);
    }

    #[test]
    fn asset_keys_parse_strictly() {
        assert_eq!(parse_asset_key("asset:a1:h2"), Some(("a1", "h2")));
        assert_eq!(parse_asset_key("asset::h"), None);
        assert_eq!(parse_asset_key("asset:a"), None);
        assert_eq!(parse_asset_key("/etc/passwd"), None);
    }
}
