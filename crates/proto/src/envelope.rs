//! The signed server list (PROTOCOL §6).
//!
//! The signature covers `CONTEXT || payload bytes`: raw bytes, so there is no
//! JSON canonicalisation to get wrong, and the context string keeps a
//! signature made for anything else from ever verifying here.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::types::ServerList;

pub const FORMAT: &str = "entropy-speedtest-servers/1";
const CONTEXT: &[u8] = b"entropy-speedtest-servers/1\n";

/// The keys every client pins (PROTOCOL §6.4): `(key_id, base64url public key)`.
pub const PINNED_KEYS: &[(&str, &str)] = &[("es-2026-10", include_str!("../../../keys/es-2026-10.pub"))];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub format: String,
    pub key_id: String,
    pub payload: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeError {
    Format(String),
    UnknownKey(String),
    Encoding(&'static str),
    BadSignature,
    Payload(String),
    Expired { expires_at: String },
    Rollback { serial: u64, min_serial: u64 },
}

impl std::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Format(s) => write!(f, "unknown server-list format {s:?}"),
            Self::UnknownKey(k) => write!(f, "server list signed with unknown key {k:?}"),
            Self::Encoding(what) => write!(f, "server list {what} is not valid base64url"),
            Self::BadSignature => write!(f, "server list signature does not verify"),
            Self::Payload(e) => write!(f, "server list payload: {e}"),
            Self::Expired { expires_at } => write!(f, "server list expired at {expires_at}"),
            Self::Rollback { serial, min_serial } => {
                write!(f, "server list serial {serial} is older than {min_serial} already accepted")
            }
        }
    }
}

impl std::error::Error for EnvelopeError {}

/// Parse a base64url (no padding) Ed25519 public key.
pub fn parse_public_key(b64: &str) -> Result<VerifyingKey, EnvelopeError> {
    let raw = B64.decode(b64.trim()).map_err(|_| EnvelopeError::Encoding("public key"))?;
    let arr: [u8; 32] = raw.try_into().map_err(|_| EnvelopeError::Encoding("public key"))?;
    VerifyingKey::from_bytes(&arr).map_err(|_| EnvelopeError::Encoding("public key"))
}

/// Parse a base64url (no padding) 32-byte Ed25519 seed.
pub fn parse_signing_key(b64: &str) -> Result<SigningKey, EnvelopeError> {
    let raw = B64.decode(b64.trim()).map_err(|_| EnvelopeError::Encoding("signing key"))?;
    let arr: [u8; 32] = raw.try_into().map_err(|_| EnvelopeError::Encoding("signing key"))?;
    Ok(SigningKey::from_bytes(&arr))
}

pub fn encode_key(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

/// Sign raw payload bytes (the JSON of a [`ServerList`]).
pub fn sign(payload: &[u8], key_id: &str, key: &SigningKey) -> Envelope {
    let mut msg = Vec::with_capacity(CONTEXT.len() + payload.len());
    msg.extend_from_slice(CONTEXT);
    msg.extend_from_slice(payload);
    let sig = key.sign(&msg);
    Envelope {
        format: FORMAT.to_string(),
        key_id: key_id.to_string(),
        payload: B64.encode(payload),
        signature: B64.encode(sig.to_bytes()),
    }
}

/// Verify an envelope against `keys`, then check expiry against `now` and
/// rollback against `min_serial` (the highest serial accepted before; 0 if none).
pub fn verify(
    env: &Envelope,
    keys: &[(&str, VerifyingKey)],
    now: OffsetDateTime,
    min_serial: u64,
) -> Result<ServerList, EnvelopeError> {
    if env.format != FORMAT {
        return Err(EnvelopeError::Format(env.format.clone()));
    }
    let key = keys
        .iter()
        .find(|(id, _)| *id == env.key_id)
        .map(|(_, k)| k)
        .ok_or_else(|| EnvelopeError::UnknownKey(env.key_id.clone()))?;
    let payload = B64.decode(&env.payload).map_err(|_| EnvelopeError::Encoding("payload"))?;
    let sig = B64.decode(&env.signature).map_err(|_| EnvelopeError::Encoding("signature"))?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| EnvelopeError::Encoding("signature"))?;
    let mut msg = Vec::with_capacity(CONTEXT.len() + payload.len());
    msg.extend_from_slice(CONTEXT);
    msg.extend_from_slice(&payload);
    key.verify(&msg, &Signature::from_bytes(&sig)).map_err(|_| EnvelopeError::BadSignature)?;

    let list: ServerList = serde_json::from_slice(&payload).map_err(|e| EnvelopeError::Payload(e.to_string()))?;
    let expires = OffsetDateTime::parse(&list.expires_at, &Rfc3339)
        .map_err(|e| EnvelopeError::Payload(format!("expires_at: {e}")))?;
    if now >= expires {
        return Err(EnvelopeError::Expired { expires_at: list.expires_at.clone() });
    }
    if list.serial < min_serial {
        return Err(EnvelopeError::Rollback { serial: list.serial, min_serial });
    }
    Ok(list)
}

/// The pinned keys, parsed. Panics only if a pinned key in the source is malformed,
/// which the tests catch.
pub fn pinned_keys() -> Vec<(&'static str, VerifyingKey)> {
    PINNED_KEYS.iter().map(|(id, k)| (*id, parse_public_key(k).expect("pinned key is valid"))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ServerEntry, ServerStatus};

    fn list(serial: u64, expires: &str) -> Vec<u8> {
        serde_json::to_vec(&ServerList {
            serial,
            issued_at: "2026-10-27T00:00:00Z".into(),
            expires_at: expires.into(),
            servers: vec![ServerEntry {
                id: "t".into(),
                name: "T".into(),
                site: None,
                url: "https://t.example".into(),
                location: None,
                protocols: vec!["h2".into()],
                status: ServerStatus::Active,
                uplink_mbps: None,
            }],
        })
        .unwrap()
    }

    fn now() -> OffsetDateTime {
        OffsetDateTime::parse("2026-11-01T00:00:00Z", &Rfc3339).unwrap()
    }

    #[test]
    fn round_trip_and_rules() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let vk = sk.verifying_key();
        let keys = [("k1", vk)];
        let env = sign(&list(5, "2027-01-01T00:00:00Z"), "k1", &sk);
        assert_eq!(verify(&env, &keys, now(), 0).unwrap().serial, 5);
        assert_eq!(verify(&env, &keys, now(), 5).unwrap().serial, 5);
        assert!(matches!(verify(&env, &keys, now(), 6), Err(EnvelopeError::Rollback { .. })));

        let old = sign(&list(5, "2026-10-30T00:00:00Z"), "k1", &sk);
        assert!(matches!(verify(&old, &keys, now(), 0), Err(EnvelopeError::Expired { .. })));

        let mut unknown = env.clone();
        unknown.key_id = "k2".into();
        assert!(matches!(verify(&unknown, &keys, now(), 0), Err(EnvelopeError::UnknownKey(_))));

        // Tamper with one payload byte.
        let mut raw = B64.decode(&env.payload).unwrap();
        raw[10] ^= 1;
        let mut tampered = env.clone();
        tampered.payload = B64.encode(raw);
        assert_eq!(verify(&tampered, &keys, now(), 0), Err(EnvelopeError::BadSignature));

        // A different key's signature.
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let forged = sign(&list(9, "2027-01-01T00:00:00Z"), "k1", &other);
        assert_eq!(verify(&forged, &keys, now(), 0), Err(EnvelopeError::BadSignature));
    }

    #[test]
    fn pinned_keys_parse() {
        assert!(!pinned_keys().is_empty());
    }

    #[test]
    fn shipped_list_verifies() {
        let env: Envelope = serde_json::from_str(include_str!("../../../servers/servers.json")).unwrap();
        // A fixed instant inside the shipped list's validity, so the test does not
        // start failing the day the list expires (re-signing is an ops task).
        let at = OffsetDateTime::parse("2026-10-28T00:00:00Z", &Rfc3339).unwrap();
        let list = verify(&env, &pinned_keys(), at, 0).unwrap();
        assert!(list.servers.iter().any(|s| s.status == ServerStatus::Active));
    }
}
