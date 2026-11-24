//! Public control API. The room platform owns match authority; the HTTP layer
//! validates request shapes and never accepts an arbitrary worker endpoint.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::json;

use crate::{
    auth::{Auth, Proof},
    catalog::{ApprovedContent, Catalog, parse_page_query},
    http::{Request, Response},
    platform::{MapRevision, Platform, PlatformError, RoomSettings, Workers},
};

pub struct Api<W> {
    pub auth: Auth,
    pub catalog: Catalog,
    pub platform: std::sync::Arc<Mutex<Platform<W>>>,
    pub content: Option<ApprovedContent>,
    pub region: &'static str,
    limiter: Mutex<HashMap<IpAddr, Budget>>,
}

struct Budget {
    available: f64,
    at: Instant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MapReference {
    id: String,
    revision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoomInput {
    #[serde(default)]
    name: String,
    #[serde(default)]
    public: bool,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    deleter_enabled: Option<bool>,
    #[serde(default)]
    allow_join_in_progress: Option<bool>,
    #[serde(default)]
    round_limit_minutes: Option<u8>,
    playlist: Vec<MapReference>,
}

struct ResolvedRoomSettings {
    settings: RoomSettings,
    deleter: Option<bool>,
    late_join: Option<bool>,
    round_limit: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    ready: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Queue {
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vote {
    id: String,
    revision: String,
    ballot_generation: u64,
}

impl<W: Workers> Api<W> {
    pub fn new(
        auth: Auth,
        catalog: Catalog,
        platform: std::sync::Arc<Mutex<Platform<W>>>,
        content: Option<ApprovedContent>,
    ) -> Self {
        Self {
            auth,
            catalog,
            platform,
            content,
            region: "eu",
            limiter: Mutex::new(HashMap::new()),
        }
    }

    pub fn handle(&self, request: Request) -> Response {
        self.route(&request)
            .unwrap_or_else(|error| Response::error(error.status, &error.message))
    }

    pub fn tick(&self) {
        self.auth.expire_sessions(Instant::now(), |players| {
            if let Ok(mut platform) = self.platform.lock() {
                for player in players {
                    platform.logout(&player);
                }
            }
        });
        if let Ok(mut platform) = self.platform.lock() {
            platform.tick(std::time::SystemTime::now());
        }
    }

    fn route(&self, request: &Request) -> Result<Response, PlatformError> {
        let method = request.head.method().as_str();
        let path = request.head.uri().path();
        if matches!(method, "POST" | "PUT" | "DELETE") && !self.allow(request.peer.ip()) {
            return Err(error(429, "rate limited"));
        }
        match (method, path) {
            ("GET", "/v1/catalog") => {
                let (offset, limit) =
                    parse_page_query(request.head.uri().query().unwrap_or_default())
                        .map_err(|_| error(400, "invalid catalog page"))?;
                return self
                    .catalog
                    .page(offset, limit)
                    .map(|page| Response::json(200, page))
                    .map_err(|_| error(400, "invalid catalog page"));
            }
            ("GET", "/v1/directory") => {
                let player = request
                    .bearer()
                    .and_then(|token| self.auth.authorize(token));
                return Ok(Response::json(
                    200,
                    self.platform
                        .lock()
                        .map_err(unavailable)?
                        .directory(self.region, player.as_deref()),
                ));
            }
            ("POST", "/v1/auth") => {
                let proof: Proof = body(request)?;
                return self
                    .auth
                    .authenticate(request.peer.ip(), proof)
                    .map(|session| Response::json(200, session))
                    .map_err(|auth| {
                        let (status, message) = auth.response();
                        error(status, message)
                    });
            }
            ("DELETE", "/v1/session") => {
                if let Some(player) = request.bearer().and_then(|token| self.auth.revoke(token)) {
                    self.platform.lock().map_err(unavailable)?.logout(&player);
                }
                return Ok(Response::json(200, json!({"closed": true})));
            }
            (_, "/v1/auth" | "/v1/catalog" | "/v1/directory" | "/v1/session") => {
                return Err(error(405, "method not allowed"));
            }
            (_, path) if path.starts_with("/v1/content/") => {
                let content = self
                    .content
                    .as_ref()
                    .ok_or_else(|| error(404, "content not found"))?;
                let response = content.respond(method, path);
                return Ok(Response {
                    status: response.status,
                    headers: response.headers,
                    body: response.body.unwrap_or_default(),
                });
            }
            _ => {}
        }
        let player = request
            .bearer()
            .and_then(|token| self.auth.authorize(token))
            .ok_or_else(|| error(401, "invalid access token"))?;
        let mut platform = self.platform.lock().map_err(unavailable)?;
        let (status, result) = match (method, path) {
            ("GET", "/v1/me" | "/v1/queue") => (200, platform.me(&player)),
            ("POST", "/v1/rooms") => {
                let room = self.settings(request)?;
                (201, platform.create_room(&player, room.settings))
            }
            ("POST", "/v1/rooms/join-code") => (
                200,
                platform.join_code(&player, &body::<Code>(request)?.code),
            ),
            ("POST", "/v1/queue") => {
                let input: Queue = body(request)?;
                let mode = if input.mode.is_empty() {
                    "retry"
                } else {
                    &input.mode
                };
                let outcome = platform.quick_play_outcome(&player, mode)?;
                (outcome.status, Ok(outcome.value))
            }
            ("DELETE", "/v1/queue") => (200, Ok(platform.cancel_quick_play(&player))),
            ("POST", "/v1/parties") => (201, platform.create_party(&player)),
            ("POST", "/v1/parties/join") => (
                200,
                platform.join_party(&player, &body::<Code>(request)?.code),
            ),
            ("POST", "/v1/parties/ready") => (
                200,
                platform.set_party_ready(&player, body::<Ready>(request)?.ready),
            ),
            ("DELETE", "/v1/parties/leave") => (200, platform.leave_party(&player)),
            (_, path) if path.starts_with("/v1/rooms/") => {
                let parts = path
                    .trim_start_matches("/v1/rooms/")
                    .split('/')
                    .collect::<Vec<_>>();
                match (method, parts.as_slice()) {
                    ("GET", [id]) => (200, platform.room(&player, id)),
                    ("POST", [id, "join"]) => (200, platform.join_room(&player, id, false)),
                    ("POST", [id, "reconnect"]) => (200, platform.reconnect(&player, id)),
                    ("POST", [id, "ready"]) => (
                        202,
                        platform.set_ready(&player, id, body::<Ready>(request)?.ready),
                    ),
                    ("POST", [id, "start"]) => (202, platform.start(&player, id)),
                    ("PUT", [id, "settings"]) => {
                        let room = self.settings(request)?;
                        (
                            200,
                            platform.change_settings(
                                &player,
                                id,
                                room.settings,
                                room.deleter,
                                room.late_join,
                                room.round_limit,
                            ),
                        )
                    }
                    ("DELETE", [id, "leave"]) => (200, platform.leave(&player, id)),
                    ("POST", [id, "vote"]) => {
                        let vote: Vote = body(request)?;
                        (
                            202,
                            platform.vote(
                                &player,
                                id,
                                &vote.id,
                                &vote.revision,
                                vote.ballot_generation,
                            ),
                        )
                    }
                    ("POST", [id, "suggest"]) => {
                        platform.room(&player, id)?;
                        (202, Ok(json!({"status": "accepted"})))
                    }
                    _ => return Err(error(404, "unknown room route")),
                }
            }
            _ => return Err(error(404, "unknown route")),
        };
        result.map(|value| Response::json(status, value))
    }

    fn settings(&self, request: &Request) -> Result<ResolvedRoomSettings, PlatformError> {
        let mut input: RoomInput = body(request)?;
        if input.mode.is_empty() {
            input.mode = "retry".into();
        }
        let playlist = input
            .playlist
            .iter()
            .map(|reference| {
                self.catalog
                    .map_for(&reference.id, &reference.revision, &input.mode)
                    .cloned()
                    .ok_or_else(|| error(400, "playlist contains an unapproved map"))
            })
            .collect::<Result<Vec<MapRevision>, _>>()?;
        Ok(ResolvedRoomSettings {
            settings: RoomSettings {
                name: input.name,
                custom: true,
                public: input.public,
                mode: input.mode,
                deleter_enabled: input.deleter_enabled.unwrap_or(true),
                allow_join_in_progress: input.allow_join_in_progress.unwrap_or(true),
                round_limit_minutes: input.round_limit_minutes.unwrap_or(0),
                playlist,
            },
            deleter: input.deleter_enabled,
            late_join: input.allow_join_in_progress,
            round_limit: input.round_limit_minutes,
        })
    }

    fn allow(&self, peer: IpAddr) -> bool {
        let now = Instant::now();
        let Ok(mut map) = self.limiter.lock() else {
            return false;
        };
        if !map.contains_key(&peer) && map.len() >= 4096 {
            map.retain(|_, budget| {
                now.saturating_duration_since(budget.at) < Duration::from_secs(60)
            });
            if map.len() >= 4096 {
                return false;
            }
        }
        let budget = map.entry(peer).or_insert(Budget {
            available: 24.0,
            at: now,
        });
        budget.available = (budget.available
            + now.saturating_duration_since(budget.at).as_secs_f64() * 8.0)
            .min(24.0);
        budget.at = now;
        if budget.available < 1.0 {
            return false;
        }
        budget.available -= 1.0;
        true
    }
}

fn body<T: for<'de> Deserialize<'de>>(request: &Request) -> Result<T, PlatformError> {
    serde_json::from_slice(&request.body).map_err(|_| error(400, "invalid JSON request"))
}

fn error(status: u16, message: &str) -> PlatformError {
    PlatformError {
        status,
        message: message.into(),
    }
}

fn unavailable<T>(_: T) -> PlatformError {
    error(503, "room service unavailable")
}
