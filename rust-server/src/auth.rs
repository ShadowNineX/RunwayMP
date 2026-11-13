//! HTTP sessions and the operator-provisioned Steam ticket verifier.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::IpAddr,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::admission::random_id;

const SESSION_LIFETIME: Duration = Duration::from_secs(900);
const FAILED_PROOF_LIFETIME: Duration = Duration::from_secs(30);
const MAX_SESSIONS: usize = 4096;
const MAX_PROOFS: usize = 4096;
const MAX_TICKET_BYTES: usize = 8192;
const MAX_HELPER_RESPONSE: usize = 4096;
const HELPER_TIMEOUT: Duration = Duration::from_secs(12);

pub enum Verifier {
    Loopback,
    SteamHelper { path: PathBuf, slot: Mutex<()> },
}

impl Verifier {
    pub fn steam_helper(path: PathBuf) -> Self {
        Self::SteamHelper {
            path,
            slot: Mutex::new(()),
        }
    }

    fn verify(&self, peer: IpAddr, steam_id: &str, proof: Vec<u8>) -> Result<(), AuthError> {
        match self {
            Self::Loopback => {
                let suffix = steam_id.strip_prefix("local-").ok_or(AuthError::Rejected)?;
                let prefix = format!("runwaymp-local:{steam_id}:");
                let nonce = proof
                    .strip_prefix(prefix.as_bytes())
                    .ok_or(AuthError::Rejected)?;
                if !peer.is_loopback()
                    || steam_id.len() > 32
                    || suffix.is_empty()
                    || !suffix
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    || proof.len() > 128
                    || nonce.is_empty()
                    || !nonce.iter().all(|b| b.is_ascii_digit() || *b == b':')
                {
                    return Err(AuthError::Rejected);
                }
                Ok(())
            }
            Self::SteamHelper { path, slot } => {
                let _slot = slot.try_lock().map_err(|_| AuthError::Busy)?;
                if !valid_steam_id(steam_id) {
                    return Err(AuthError::Rejected);
                }
                verify_with_helper(path, steam_id, proof)
            }
        }
    }
}

fn valid_steam_id(steam_id: &str) -> bool {
    steam_id.len() == 17
        && steam_id.starts_with("7656119")
        && steam_id.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthError {
    Invalid,
    Rejected,
    Busy,
    Unavailable,
}

impl AuthError {
    pub fn response(self) -> (u16, &'static str) {
        match self {
            Self::Invalid => (400, "invalid Steam ticket"),
            Self::Rejected => (401, "Steam ticket rejected"),
            Self::Busy => (429, "authentication busy or ticket already used"),
            Self::Unavailable => (503, "Steam ticket verification is unavailable"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub ticket: String,
    pub steam_id: String,
}

#[derive(Serialize)]
pub struct Authenticated {
    pub access_token: String,
    pub player_id: String,
    pub expires_in: u64,
    #[cfg(feature = "dev-tools")]
    pub dev_tools: bool,
}

struct Session {
    player_id: String,
    expires: Instant,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Session>,
    players: HashMap<String, String>,
    proofs: HashMap<[u8; 32], Instant>,
}

pub struct Auth {
    verifier: Verifier,
    state: Mutex<State>,
}

impl Auth {
    pub fn new(verifier: Verifier) -> Self {
        Self {
            verifier,
            state: Mutex::new(State::default()),
        }
    }

    pub fn authenticate(&self, peer: IpAddr, request: Proof) -> Result<Authenticated, AuthError> {
        let ticket = decode_hex_ticket(&request.ticket).ok_or(AuthError::Invalid)?;
        if request.steam_id.is_empty() || request.steam_id.len() > 32 {
            return Err(AuthError::Invalid);
        }
        let digest: [u8; 32] = Sha256::digest(&ticket).into();
        let now = Instant::now();
        {
            let mut state = self.state.lock().map_err(|_| AuthError::Unavailable)?;
            state.proofs.retain(|_, expires| *expires > now);
            if state.sessions.len() >= MAX_SESSIONS
                || state.proofs.len() >= MAX_PROOFS
                || state.proofs.contains_key(&digest)
            {
                return Err(AuthError::Busy);
            }
            state.proofs.insert(digest, now + SESSION_LIFETIME);
        }
        if let Err(error) = self.verifier.verify(peer, &request.steam_id, ticket) {
            let mut state = self.state.lock().map_err(|_| AuthError::Unavailable)?;
            if error == AuthError::Rejected {
                state
                    .proofs
                    .insert(digest, Instant::now() + FAILED_PROOF_LIFETIME);
            } else {
                state.proofs.remove(&digest);
            }
            return Err(error);
        }
        let token = random_id("at_").map_err(|_| AuthError::Unavailable)?;
        let mut state = self.state.lock().map_err(|_| AuthError::Unavailable)?;
        if let Some(previous) = state
            .players
            .insert(request.steam_id.clone(), token.clone())
        {
            state.sessions.remove(&previous);
        }
        state.sessions.insert(
            token.clone(),
            Session {
                player_id: request.steam_id.clone(),
                expires: Instant::now() + SESSION_LIFETIME,
            },
        );
        Ok(Authenticated {
            access_token: token,
            player_id: request.steam_id,
            expires_in: SESSION_LIFETIME.as_secs(),
            #[cfg(feature = "dev-tools")]
            dev_tools: matches!(self.verifier, Verifier::Loopback),
        })
    }

    pub fn authorize(&self, bearer: &str) -> Option<String> {
        let mut state = self.state.lock().ok()?;
        let session = state.sessions.get_mut(bearer)?;
        let now = Instant::now();
        if session.expires <= now {
            return None;
        }
        session.expires = now + SESSION_LIFETIME;
        Some(session.player_id.clone())
    }

    pub fn revoke(&self, bearer: &str) -> Option<String> {
        let mut state = self.state.lock().ok()?;
        let session = state.sessions.remove(bearer)?;
        state.players.remove(&session.player_id);
        Some(session.player_id)
    }

    /// Keep replacement sign-ins serialized with cleanup of the old room
    /// membership. The callback must not call back into this Auth instance.
    pub fn expire_sessions(&self, now: Instant, cleanup: impl FnOnce(Vec<String>)) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let expired = state
            .sessions
            .iter()
            .filter(|(_, session)| session.expires <= now)
            .map(|(token, session)| (token.clone(), session.player_id.clone()))
            .collect::<Vec<_>>();
        let mut players = Vec::with_capacity(expired.len());
        for (token, player) in expired {
            state.sessions.remove(&token);
            if state.players.get(&player) == Some(&token) {
                state.players.remove(&player);
                players.push(player);
            }
        }
        if !players.is_empty() {
            cleanup(players);
        }
    }
}

fn decode_hex_ticket(encoded: &str) -> Option<Vec<u8>> {
    let (pairs, remainder) = encoded.as_bytes().as_chunks::<2>();
    if pairs.is_empty() || pairs.len() > MAX_TICKET_BYTES || !remainder.is_empty() {
        return None;
    }
    fn digit(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    pairs
        .iter()
        .map(|pair| Some((digit(pair[0])? << 4) | digit(pair[1])?))
        .collect()
}

fn verify_with_helper(path: &PathBuf, id: &str, proof: Vec<u8>) -> Result<(), AuthError> {
    #[derive(Deserialize)]
    struct Reply {
        steam_id: String,
        valid: bool,
    }

    let body = serde_json::to_vec(
        &serde_json::json!({"ticket": STANDARD.encode(proof), "claimed_steam_id": id}),
    )
    .map_err(|_| AuthError::Unavailable)?;
    let mut child = Command::new(path)
        .arg("--runwaymp-steam-auth-json")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| AuthError::Unavailable)?;
    let mut stdin = child.stdin.take().expect("piped helper stdin");
    let stdout = child.stdout.take().expect("piped helper stdout");
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = stdin.write_all(&body);
    });
    thread::spawn(move || {
        let mut response = Vec::new();
        let result = stdout
            .take((MAX_HELPER_RESPONSE + 1) as u64)
            .read_to_end(&mut response)
            .map(|_| response);
        let _ = tx.send(result);
    });
    let deadline = Instant::now() + HELPER_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(AuthError::Unavailable);
            }
        }
    };
    let response = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| AuthError::Unavailable)?
        .map_err(|_| AuthError::Unavailable)?;
    if response.len() > MAX_HELPER_RESPONSE {
        return Err(AuthError::Unavailable);
    }
    let reply: Reply = serde_json::from_slice(&response).map_err(|_| AuthError::Rejected)?;
    if !status.success() || !reply.valid || reply.steam_id != id {
        return Err(AuthError::Rejected);
    }
    Ok(())
}
