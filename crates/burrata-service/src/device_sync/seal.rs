//! End-to-end sealing of connection secrets to one device's sync key.
//!
//! X25519 (ephemeral sender key, recipient static key) -> SHA-256 key
//! derivation bound to both public keys -> ChaCha20-Poly1305. The relay (hub)
//! sees only the ciphertext and cannot open it.
use ring::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut out = [0u8; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| "no secure random source".to_string())?;
    Ok(out)
}

/// A device's sync key pair. The secret half belongs in the platform secret store.
pub struct SyncKeys {
    secret: StaticSecret,
}

impl SyncKeys {
    pub fn generate() -> Result<Self, String> {
        Ok(Self {
            secret: StaticSecret::from(random::<32>()?),
        })
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let bytes: [u8; 32] = unhex(text.trim())?.try_into().ok()?;
        Some(Self {
            secret: StaticSecret::from(bytes),
        })
    }

    /// For the secret store only; never log or return this.
    pub fn secret_hex(&self) -> String {
        hex(&self.secret.to_bytes())
    }

    pub fn public_hex(&self) -> String {
        hex(PublicKey::from(&self.secret).as_bytes())
    }

    /// The Ed25519 signing key, derived from the sync secret (one secret to store).
    fn signing(&self) -> ring::signature::Ed25519KeyPair {
        let mut hasher = Sha256::new();
        hasher.update(b"burrata-device-sync-sign-v1");
        hasher.update(self.secret.to_bytes());
        let seed: [u8; 32] = hasher.finalize().into();
        ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).expect("32-byte seed")
    }

    pub fn sign_public_hex(&self) -> String {
        use ring::signature::KeyPair;
        hex(self.signing().public_key().as_ref())
    }

    pub fn sign(&self, message: &str) -> String {
        hex(self.signing().sign(message.as_bytes()).as_ref())
    }

    pub fn open(&self, sealed: &Value, aad: &str) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
        let field = |k: &str| {
            sealed[k]
                .as_str()
                .and_then(unhex)
                .ok_or_else(|| "malformed sealed secret".to_string())
        };
        let epk: [u8; 32] = field("epk")?
            .try_into()
            .map_err(|_| "malformed sealed secret".to_string())?;
        let nonce: [u8; 12] = field("nonce")?
            .try_into()
            .map_err(|_| "malformed sealed secret".to_string())?;
        let mut data = zeroize::Zeroizing::new(field("ct")?);
        let shared = self.secret.diffie_hellman(&PublicKey::from(epk));
        let key = derive(
            shared.as_bytes(),
            &epk,
            PublicKey::from(&self.secret).as_bytes(),
        )?;
        let opened = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad.as_bytes()),
                &mut *data,
            )
            .map_err(|_| "this secret is not sealed for this device".to_string())?;
        let out = zeroize::Zeroizing::new(opened.to_vec());
        Ok(out)
    }
}

/// Verify a signature made by [`SyncKeys::sign`] against a hex public key.
pub fn verify(public_hex: &str, message: &str, signature_hex: &str) -> bool {
    let (Some(public), Some(sig)) = (unhex(public_hex), unhex(signature_hex)) else {
        return false;
    };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public)
        .verify(message.as_bytes(), &sig)
        .is_ok()
}

fn derive(shared: &[u8], epk: &[u8], rpk: &[u8]) -> Result<LessSafeKey, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"burrata-device-sync-seal-v1");
    hasher.update(shared);
    hasher.update(epk);
    hasher.update(rpk);
    let key = hasher.finalize();
    UnboundKey::new(&CHACHA20_POLY1305, &key)
        .map(LessSafeKey::new)
        .map_err(|_| "cannot derive key".to_string())
}

/// Seal `plaintext` to `recipient_public_hex`. `aad` binds sender, recipient and provider.
pub fn seal(plaintext: &[u8], recipient_public_hex: &str, aad: &str) -> Result<Value, String> {
    let rpk: [u8; 32] = unhex(recipient_public_hex)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| "invalid recipient key".to_string())?;
    let eph = StaticSecret::from(random::<32>()?);
    let epk = PublicKey::from(&eph);
    let shared = eph.diffie_hellman(&PublicKey::from(rpk));
    let key = derive(shared.as_bytes(), epk.as_bytes(), &rpk)?;
    let nonce = random::<12>()?;
    let mut data = zeroize::Zeroizing::new(plaintext.to_vec());
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad.as_bytes()),
        &mut *data,
    )
    .map_err(|_| "cannot seal".to_string())?;
    let _ = aead::MAX_TAG_LEN;
    Ok(json!({"v":1,"epk":hex(epk.as_bytes()),"nonce":hex(&nonce),"ct":hex(&data)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_recipient_can_open() {
        let phone = SyncKeys::generate().unwrap();
        let hub = SyncKeys::generate().unwrap();
        let sealed = seal(b"top secret", &phone.public_hex(), "desktop>phone|slskd").unwrap();
        assert!(!sealed.to_string().contains("top secret"));
        assert_eq!(
            phone
                .open(&sealed, "desktop>phone|slskd")
                .unwrap()
                .as_slice(),
            b"top secret"
        );
        assert!(hub.open(&sealed, "desktop>phone|slskd").is_err());
        assert!(
            phone.open(&sealed, "desktop>hub|slskd").is_err(),
            "aad is bound"
        );
    }

    #[test]
    fn keys_round_trip_through_hex() {
        let keys = SyncKeys::generate().unwrap();
        let again = SyncKeys::from_hex(&keys.secret_hex()).unwrap();
        assert_eq!(keys.public_hex(), again.public_hex());
    }
}
