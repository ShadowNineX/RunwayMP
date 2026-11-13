//! Signed, short-lived ENet reservations. A signature proves the master
//! issued a ticket; the live room must still atomically consume its nonce.

use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use runwaymp_protocol::MAX_ADMISSION_TOKEN_BYTES;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct AdmissionIssuer(hmac::Key);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionClaims {
    #[serde(rename = "p")]
    pub player_id: String,
    #[serde(rename = "r")]
    pub room_id: String,
    #[serde(rename = "w")]
    pub worker_id: String,
    #[serde(rename = "n")]
    pub nonce: String,
    #[serde(rename = "e")]
    pub expires_unix: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmissionError;

impl fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid or expired admission")
    }
}

impl std::error::Error for AdmissionError {}

fn valid_component(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':'))
}

impl AdmissionClaims {
    fn valid(&self) -> bool {
        self.expires_unix != 0
            && [&self.player_id, &self.room_id, &self.worker_id, &self.nonce]
                .into_iter()
                .all(|part| valid_component(part))
    }
}

impl AdmissionIssuer {
    pub fn new(key: &[u8]) -> Result<Self, AdmissionError> {
        if key.len() < 32 {
            return Err(AdmissionError);
        }
        Ok(Self(hmac::Key::new(hmac::HMAC_SHA256, key)))
    }

    pub fn random() -> Result<Self, AdmissionError> {
        let mut key = [0; 32];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| AdmissionError)?;
        Self::new(&key)
    }

    pub fn issue(&self, claims: &AdmissionClaims) -> Result<String, AdmissionError> {
        if !claims.valid() {
            return Err(AdmissionError);
        }
        let payload =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(|_| AdmissionError)?);
        let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&self.0, payload.as_bytes()));
        let token = format!("{payload}.{signature}");
        (token.len() <= MAX_ADMISSION_TOKEN_BYTES)
            .then_some(token)
            .ok_or(AdmissionError)
    }

    pub fn verify_worker(
        &self,
        token: &str,
        room_id: &str,
        worker_id: &str,
        now: SystemTime,
    ) -> Result<AdmissionClaims, AdmissionError> {
        if token.len() > MAX_ADMISSION_TOKEN_BYTES {
            return Err(AdmissionError);
        }
        let (payload, signature) = token.split_once('.').ok_or(AdmissionError)?;
        let signature = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| AdmissionError)?;
        hmac::verify(&self.0, payload.as_bytes(), &signature).map_err(|_| AdmissionError)?;
        let payload = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| AdmissionError)?;
        let claims: AdmissionClaims =
            serde_json::from_slice(&payload).map_err(|_| AdmissionError)?;
        if !claims.valid()
            || claims.expires_unix <= unix_seconds(now)
            || claims.room_id != room_id
            || claims.worker_id != worker_id
        {
            return Err(AdmissionError);
        }
        Ok(claims)
    }
}

pub fn unix_seconds(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub fn random_id(prefix: &str) -> Result<String, AdmissionError> {
    let mut bytes = [0; 24];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| AdmissionError)?;
    Ok(format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes)))
}
