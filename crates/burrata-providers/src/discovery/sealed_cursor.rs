//! A buffered search cursor carries result rows back to the program that wrote them, so it is
//! signed: only what this run issued, to the same caller, is read again.

use base64::Engine;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;

static KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut key = [0; 32];
    key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key
});

/// HMAC-SHA256 (RFC 2104) for a key no longer than one block.
fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(key);
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    for part in parts {
        inner.update(part);
    }
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// The guest asking, or nothing for the host. A device's short id can be given out again, so
/// when its record was issued counts too.
fn caller() -> String {
    burrata_store::storage::guest_search_scope()
        .map(|scope| format!("{}\n{}", scope.device_id, scope.issued))
        .unwrap_or_default()
}

fn tag(prefix: &str, payload: &[u8]) -> [u8; 32] {
    let who = caller();
    // Lengths keep one field from running into the next.
    let who_length = (who.len() as u64).to_le_bytes();
    hmac(
        &KEY[..],
        &[prefix.as_bytes(), &who_length, who.as_bytes(), payload],
    )
}

pub(super) fn seal(prefix: &str, payload: &[u8]) -> String {
    format!(
        "{prefix}{}.{}",
        B64.encode(payload),
        B64.encode(tag(prefix, payload))
    )
}

/// The payload, when this program wrote the cursor for this caller.
pub(super) fn open(prefix: &str, value: &str) -> Option<Vec<u8>> {
    let (payload, signature) = value.strip_prefix(prefix)?.split_once('.')?;
    let payload = B64.decode(payload).ok()?;
    let signature = B64.decode(signature).ok()?;
    let expected = tag(prefix, &payload);
    let difference = expected
        .iter()
        .zip(&signature)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b));
    (signature.len() == expected.len() && difference == 0).then_some(payload)
}

/// A signed-cursor form that cannot be used: altered, someone else's or from before a restart.
pub(super) fn unusable(value: &str, longest: usize) -> bool {
    ["dsb1:", "ap1:"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        && (value.len() > longest
            || (open("dsb1:", value).is_none() && open("ap1:", value).is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_the_published_vector() {
        // RFC 4231, test case 2.
        let tag = hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        let hex: String = tag.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn only_an_unaltered_cursor_of_this_caller_opens() {
        let sealed = seal("dsb1:", b"{}");
        assert_eq!(open("dsb1:", &sealed).as_deref(), Some(&b"{}"[..]));
        assert!(!unusable(&sealed, 1024));
        let forged = format!("dsb1:{}", B64.encode(b"{}"));
        assert!(unusable(&forged, 1024));
        let (_, signature) = sealed.split_once('.').unwrap();
        assert!(unusable(
            &format!("dsb1:{}.{signature}", B64.encode(b"[]")),
            1024
        ));
        let guest = burrata_store::storage::GuestSearchScope {
            device_id: "guest-1".into(),
            ..Default::default()
        };
        burrata_store::storage::GUEST_CALLER.sync_scope(guest.clone(), || {
            assert!(unusable(&sealed, 1024));
        });
        // The same short id given out again is another caller.
        let theirs =
            burrata_store::storage::GUEST_CALLER.sync_scope(guest.clone(), || seal("dsb1:", b"{}"));
        let later = burrata_store::storage::GuestSearchScope {
            issued: "later".into(),
            ..guest
        };
        burrata_store::storage::GUEST_CALLER.sync_scope(later, || {
            assert!(unusable(&theirs, 1024));
        });
        assert!(!unusable("mb1:1,2,3", 1024));
    }
}
