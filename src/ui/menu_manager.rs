//! Multiplayer menu coordinator.
//!
//! HTTP/content work stays in `services`; this coordinator consumes copied
//! results on the game thread and only then updates the UMG view.

use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::{Value as Json, json};

use super::{
    Action, ActionKind, Lobby, Map, NativeMenu, NativeMenuRenderer, Party, Room, Rules, Screen,
    View,
};
use crate::{
    network::{ApprovedMapMetadata, NetworkManager, State as NetworkState},
    services::{
        content::{ContentCache, Manifest},
        platform::PlatformClient,
        steam::{State as SteamState, SteamIdentity},
    },
    unreal::Object,
};

#[derive(Clone, Debug)]
struct CatalogMap {
    id: String,
    revision: String,
}

const MAX_CATALOG_ENTRIES: usize = 8192;
const CATALOG_PAGE_LIMIT: usize = 128;

#[derive(Debug)]
struct CatalogStaging {
    snapshot: String,
    total: usize,
    next_offset: usize,
    maps: BTreeMap<String, (CatalogMap, Map)>,
}

pub struct MenuManager {
    native: NativeMenu,
    renderer: NativeMenuRenderer,
    view: View,
    platform: PlatformClient,
    identity: SteamIdentity,
    content: ContentCache,
    mod_root: PathBuf,
    catalog: BTreeMap<String, CatalogMap>,
    catalog_staging: Option<CatalogStaging>,
    catalog_refresh_inflight: bool,
    allow_loopback_content: bool,
    player_id: String,
    room_id: String,
    worker_id: String,
    room_name: String,
    display_name: String,
    last_sent_display_name: String,
    last_name_player_id: u32,
    last_name_lookup: Option<Instant>,
    selected_map: String,
    content_generation: u64,
    prepared_manifest: String,
    content_failed: bool,
    approved_metadata: ApprovedMapMetadata,
    authenticated: bool,
    auth_sent: bool,
    leaving: bool,
    queued: bool,
    mutating: bool,
    faulted: bool,
    auth_deadline: Option<Instant>,
    leave_deadline: Option<Instant>,
    next_poll: Instant,
    game_status: String,
}

impl MenuManager {
    pub fn new(mod_root: PathBuf) -> Self {
        Self {
            native: NativeMenu::new(),
            renderer: NativeMenuRenderer::new(),
            view: View::default(),
            platform: PlatformClient::new(),
            identity: SteamIdentity::new(),
            content: ContentCache::new(mod_root.clone()),
            mod_root,
            catalog: BTreeMap::new(),
            catalog_staging: None,
            catalog_refresh_inflight: false,
            allow_loopback_content: false,
            player_id: String::new(),
            room_id: String::new(),
            worker_id: String::new(),
            room_name: String::new(),
            display_name: String::new(),
            last_sent_display_name: String::new(),
            last_name_player_id: 0,
            last_name_lookup: None,
            selected_map: String::new(),
            content_generation: 0,
            prepared_manifest: String::new(),
            content_failed: false,
            approved_metadata: ApprovedMapMetadata::default(),
            authenticated: false,
            auth_sent: false,
            leaving: false,
            queued: false,
            mutating: false,
            faulted: false,
            auth_deadline: None,
            leave_deadline: None,
            next_poll: Instant::now(),
            game_status: String::new(),
        }
    }

    pub fn multiplayer_active(&self) -> bool {
        self.view.open
    }
    /// This identity is sampled from the current native world, including
    /// singleplayer; the last network status is not an authority for eviction.
    pub fn protect_native_content(&self, native_id: Option<&str>) {
        match native_id {
            None => self.content.mark_native_identity_unknown(),
            Some(id)
                if id
                    .strip_prefix("runwaymp-")
                    .is_some_and(ContentCache::valid_sha256) =>
            {
                self.content.protect_native_level(id);
            }
            Some(_) => self.content.confirm_no_native_level(),
        }
    }
    pub fn toggle_race_menu(&mut self) {
        if self.view.open {
            self.native.request_toggle_race_menu();
        }
    }

    pub fn on_event(&mut self, object: Object, name: &str) -> bool {
        if self.faulted {
            return false;
        }
        self.renderer.on_event(&mut self.native, object, name)
    }

    pub fn update(&mut self, network: &mut NetworkManager) {
        if self.faulted {
            self.native.take_actions();
            return;
        }
        for action in self.native.take_actions() {
            self.action(network, action);
        }
        if self.view.open {
            if !self.leaving {
                self.advance_auth();
            }
            for response in self.platform.take_responses() {
                self.response(
                    network,
                    response.tag,
                    response.status,
                    response.body,
                    response.error,
                    response.generation,
                );
            }
            for result in self.content.take_results() {
                if self.leaving
                    || result.request_generation != self.content_generation
                    || !result
                        .sha256
                        .eq_ignore_ascii_case(&self.approved_metadata.content_hash)
                {
                    continue;
                }
                if !result.error.is_empty() {
                    self.content_failed = true;
                    self.view.error = result.error;
                    continue;
                }
                if result.path.as_os_str().is_empty() || result.native_path.as_os_str().is_empty() {
                    self.content_failed = true;
                    self.view.error = "Verified content has no native level file.".into();
                    continue;
                }
                self.approved_metadata.cache_path = result.path.to_string_lossy().into_owned();
                self.approved_metadata.native_path =
                    result.native_path.to_string_lossy().into_owned();
                self.approved_metadata.native_id = if self.approved_metadata.custom_content {
                    format!("runwaymp-{}", result.sha256)
                } else {
                    self.approved_metadata.id.clone()
                };
                self.approved_metadata.content_verified = true;
                network.set_approved_map(self.approved_metadata.clone());
                self.view.status = "Map content verified. Loading and preparing the race…".into();
            }
            if self.leaving
                && self
                    .leave_deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
            {
                self.finish_leave();
            }
            if self.authenticated && !self.leaving {
                self.refresh_display_name(network, false);
            }
            if self.authenticated
                && !self.leaving
                && !self.mutating
                && Instant::now() >= self.next_poll
            {
                self.refresh(false);
            }
            if network.state() == NetworkState::Failed {
                self.view.error = network.get_last_error().to_owned();
            }
            self.publish_network(network);
        }
        self.view.actions_available =
            self.authenticated && !self.leaving && !self.mutating && !self.faulted;
        self.view.refresh_available = self.view.actions_available;
        self.view.quick_play_available = self.view.actions_available
            && !self.queued
            && self.room_id.is_empty()
            && (!self.view.party.active || self.view.party.leader);
        self.view.create_room_available =
            self.view.quick_play_available && !self.catalog.is_empty();
        self.view.join_code_available = self.view.quick_play_available;
        self.view.party_available = self.view.actions_available && self.room_id.is_empty();
        self.view.queued = self.queued;
        self.view.name = self.display_name.clone();
        self.native.update(self.view.clone());
        self.renderer.update(&mut self.native);
    }

    pub fn publish(
        &mut self,
        network: &NetworkManager,
        _level_name: &str,
        _visible: u32,
        game_status: &str,
    ) {
        self.game_status = game_status.to_owned();
        if self.view.open {
            self.publish_network(network);
        }
    }

    pub fn report_fault(&mut self, error: impl Into<String>) {
        if self.faulted {
            return;
        }
        self.faulted = true;
        self.platform.close();
        self.identity.cancel();
        self.view.error = error.into();
        self.renderer.shutdown(&mut self.native);
        self.view.open = false;
        self.view.actions_available = false;
        crate::unreal::log(&self.view.error);
    }

    pub fn shutdown(&mut self) {
        self.platform.close();
        self.identity.cancel();
        self.renderer.shutdown(&mut self.native);
    }

    fn action(&mut self, network: &mut NetworkManager, action: Action) {
        if self.faulted && action.kind != ActionKind::CloseMultiplayer {
            return;
        }
        match action.kind {
            ActionKind::OpenMultiplayer => self.enter(network),
            ActionKind::CloseMultiplayer => self.leave(network),
            ActionKind::ToggleRaceMenu => self.view.race_menu_open = !self.view.race_menu_open,
            _ if !self.authenticated || self.leaving || self.faulted => {}
            ActionKind::Refresh => {
                if self.content_failed {
                    self.content_failed = false;
                    self.prepared_manifest.clear();
                    self.view.error.clear();
                }
                if !network.is_active() && !self.room_id.is_empty() {
                    self.worker_id.clear();
                    self.send(
                        "reconnect",
                        "POST",
                        &format!("/v1/rooms/{}/reconnect", self.room_id),
                        json!({}),
                    );
                } else {
                    self.refresh(true);
                }
            }
            ActionKind::QuickPlay => {
                if self.send("queue", "POST", "/v1/queue", json!({"mode":"retry"})) {
                    self.queued = true;
                    self.view.status = "Finding a race for your party…".into();
                }
            }
            ActionKind::CancelQueue => {
                self.send("cancel_queue", "DELETE", "/v1/queue", json!({}));
            }
            ActionKind::CreateRoom => {
                if let Some(map) = self.catalog.values().next().cloned() {
                    let name = if self.display_name.is_empty() {
                        "Custom match".to_owned()
                    } else {
                        format!("{}'s match", self.display_name)
                    };
                    self.send("create", "POST", "/v1/rooms", json!({"name":name,"public":false,"mode":"retry","playlist":[{"id":map.id,"revision":map.revision}]}));
                } else {
                    self.view.error = "No approved maps are available.".into();
                }
            }
            ActionKind::JoinRoom if valid_id(&action.value) => {
                self.send(
                    "join",
                    "POST",
                    &format!("/v1/rooms/{}/join", action.value),
                    json!({}),
                );
            }
            ActionKind::JoinCode => {
                self.send(
                    "join",
                    "POST",
                    "/v1/rooms/join-code",
                    json!({"code":action.value}),
                );
            }
            ActionKind::CreateParty => {
                self.send("party", "POST", "/v1/parties", json!({}));
            }
            ActionKind::JoinParty => {
                self.send(
                    "party",
                    "POST",
                    "/v1/parties/join",
                    json!({"code":action.value}),
                );
            }
            ActionKind::LeaveParty => {
                self.send("party", "DELETE", "/v1/parties/leave", json!({}));
            }
            ActionKind::SetPartyReady => {
                self.send(
                    "party_ready",
                    "POST",
                    "/v1/parties/ready",
                    json!({"ready":!self.view.party.ready}),
                );
            }
            ActionKind::LeaveMatch | ActionKind::LeaveRoom => {
                self.content_generation = self.content_generation.wrapping_add(1);
                self.content.cancel(self.content_generation);
                self.prepared_manifest.clear();
                self.approved_metadata = ApprovedMapMetadata::default();
                self.content_failed = false;
                network.set_approved_map(ApprovedMapMetadata::default());
                network.shutdown();
                if !self.room_id.is_empty() {
                    self.send(
                        "leave_room",
                        "DELETE",
                        &format!("/v1/rooms/{}/leave", self.room_id),
                        json!({}),
                    );
                }
            }
            ActionKind::SetReady => {
                self.send(
                    if self.view.lobby.ready {
                        "unready"
                    } else {
                        "ready"
                    },
                    "POST",
                    &format!("/v1/rooms/{}/ready", self.room_id),
                    json!({"ready":!self.view.lobby.ready}),
                );
            }
            ActionKind::StartMatch => {
                self.send(
                    "start",
                    "POST",
                    &format!("/v1/rooms/{}/start", self.room_id),
                    json!({}),
                );
            }
            ActionKind::Retry => network.request_retry(),
            ActionKind::SelectMap
            | ActionKind::RandomMap
            | ActionKind::TogglePrivacy
            | ActionKind::SetMode => self.update_settings(action),
            ActionKind::VoteMap | ActionKind::SuggestMap => {
                if let Some(map) = self.catalog.get(&action.value) {
                    let suffix = if action.kind == ActionKind::VoteMap {
                        "vote"
                    } else {
                        "suggest"
                    };
                    self.send(
                        "vote",
                        "POST",
                        &format!("/v1/rooms/{}/{}", self.room_id, suffix),
                        json!({"id":map.id,"revision":map.revision}),
                    );
                }
            }
            ActionKind::PreviousPage | ActionKind::NextPage => {}
            _ => {}
        }
    }

    fn enter(&mut self, network: &mut NetworkManager) {
        if self.view.open || self.faulted {
            return;
        }
        self.view = View {
            open: true,
            status: "Connecting to multiplayer…".into(),
            ..View::default()
        };
        self.catalog.clear();
        self.clear_catalog_staging();
        self.authenticated = false;
        self.auth_sent = false;
        self.leaving = false;
        self.mutating = false;
        let config: Json = bounded_configuration(&self.mod_root.join("client.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Json::Null);
        let master = config
            .get("master_url")
            .and_then(Json::as_str)
            .unwrap_or("");
        let loopback = config
            .get("allow_loopback_http")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        if master.is_empty() {
            self.view.error =
                "No multiplayer service configured. Set master_url in client.json.".into();
            return;
        }
        if let Err(error) = self.platform.open(master.into(), loopback) {
            self.view.error = error;
            return;
        }
        self.refresh_display_name(network, true);
        let local = config
            .get("local_dev_auth")
            .and_then(Json::as_bool)
            .unwrap_or(false)
            && loopback
            && is_loopback_http(master);
        self.allow_loopback_content = local;
        let started = if local {
            self.identity
                .begin_local_dev(format!("local-{}", std::process::id()))
        } else {
            self.identity.begin()
        };
        if !started {
            self.view.error = self.identity.error();
            return;
        }
        self.auth_deadline = Some(Instant::now() + Duration::from_secs(20));
        self.view.status = if local {
            "Creating a local test session…"
        } else {
            "Verifying your existing Steam session…"
        }
        .into();
    }

    fn leave(&mut self, network: &mut NetworkManager) {
        if self.leaving {
            return;
        }
        network.shutdown();
        self.identity.cancel();
        self.platform.cancel_pending();
        self.clear_catalog_staging();
        self.content_generation = self.content_generation.wrapping_add(1);
        self.content.cancel(self.content_generation);
        self.leaving = true;
        self.view.status = "Leaving multiplayer…".into();
        self.view.error.clear();
        self.leave_deadline = Some(Instant::now() + Duration::from_secs(12));
        if !self.authenticated || !self.send("exit", "DELETE", "/v1/session", Json::Null) {
            self.finish_leave();
        }
    }

    fn finish_leave(&mut self) {
        self.platform.close();
        self.identity.cancel();
        self.view = View::default();
        self.authenticated = false;
        self.auth_sent = false;
        self.leaving = false;
        self.queued = false;
        self.mutating = false;
        self.room_id.clear();
        self.worker_id.clear();
        self.player_id.clear();
        self.catalog.clear();
        self.clear_catalog_staging();
        self.allow_loopback_content = false;
        self.prepared_manifest.clear();
        self.approved_metadata = ApprovedMapMetadata::default();
        self.leave_deadline = None;
        self.native.close();
    }

    fn revoke_content(&mut self, network: &mut NetworkManager) {
        self.content_generation = self.content_generation.wrapping_add(1);
        self.content.cancel(self.content_generation);
        self.prepared_manifest.clear();
        self.approved_metadata = ApprovedMapMetadata::default();
        self.content_failed = false;
        network.set_approved_map(ApprovedMapMetadata::default());
    }

    fn refresh_display_name(&mut self, network: &mut NetworkManager, force: bool) {
        if !force
            && self
                .last_name_lookup
                .is_some_and(|last| last.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.last_name_lookup = Some(Instant::now());
        let controller = crate::unreal::find_first("PC_MainMenu_C");
        let name = controller
            .get_string("playerid")
            .map(|s| normalize_display_name(&s))
            .unwrap_or_default();
        let online = controller
            .get_bool("connectedToAnOnlineService")
            .unwrap_or(false);
        let id = controller.get_string("uniqueID").unwrap_or_default();
        let detected = if !name.starts_with("guest_") && (online || valid_steam_id(&id)) {
            name
        } else {
            String::new()
        };
        let player = network.get_local_player_id();
        if network.is_connected()
            && !detected.is_empty()
            && (force
                || detected != self.display_name
                || player != self.last_name_player_id
                || detected != self.last_sent_display_name)
        {
            network.set_player_name(&detected);
            self.last_sent_display_name = detected.clone();
        }
        self.last_name_player_id = player;
        self.display_name = detected;
    }

    fn advance_auth(&mut self) {
        if self.auth_sent || !self.platform.active() {
            return;
        }
        match self.identity.poll() {
            SteamState::Ready => {
                let proof = self.identity.ticket_hex();
                let steam_id = self.identity.steam_id();
                self.auth_sent = self.send(
                    "auth",
                    "POST",
                    "/v1/auth",
                    json!({"ticket":proof,"steam_id":steam_id}),
                );
            }
            SteamState::Failed => self.view.error = self.identity.error(),
            _ => {
                if self
                    .auth_deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
                {
                    self.view.error =
                        "Steam authentication timed out. Leave and retry Multiplayer.".into();
                }
            }
        }
    }

    fn send(&mut self, tag: &str, method: &str, path: &str, body: Json) -> bool {
        if method != "GET" && tag != "auth" && tag != "exit" && self.mutating {
            return false;
        }
        let sent = self.platform.request(
            tag.into(),
            method.into(),
            path.into(),
            if body.is_null() {
                String::new()
            } else {
                body.to_string()
            },
        );
        if !sent {
            self.view.error = "A service request is already pending. Please wait.".into();
            return false;
        }
        if method != "GET" && tag != "auth" && tag != "exit" {
            self.mutating = true;
        }
        true
    }

    fn refresh(&mut self, refresh_catalog: bool) {
        if !self.authenticated || self.leaving {
            return;
        }
        if refresh_catalog && !self.catalog_refresh_inflight {
            self.catalog_refresh_inflight = self.send(
                "catalog:0",
                "GET",
                &format!("/v1/catalog?offset=0&limit={CATALOG_PAGE_LIMIT}"),
                json!({}),
            );
        }
        if !self.platform.is_pending("directory") {
            self.send("directory", "GET", "/v1/directory", json!({}));
        }
        if !self.platform.is_pending("me") {
            self.send("me", "GET", "/v1/me", json!({}));
        }
        self.next_poll = Instant::now() + Duration::from_secs(3);
    }

    fn response(
        &mut self,
        network: &mut NetworkManager,
        tag: String,
        status: u16,
        body: String,
        error: String,
        generation: u64,
    ) {
        if generation != self.platform.generation() || !self.view.open {
            return;
        }
        if self.leaving {
            if tag == "exit" {
                self.finish_leave();
            }
            return;
        }
        let parsed = if body.is_empty() {
            Ok(Json::Null)
        } else {
            serde_json::from_str(&body)
        };
        let invalid = parsed.is_err();
        let value = parsed.unwrap_or(Json::Null);
        if !is_catalog_tag(&tag) && tag != "directory" && tag != "me" && tag != "auth" {
            self.mutating = false;
        }
        if !error.is_empty() || invalid || !(200..300).contains(&status) {
            self.view.error = if !error.is_empty() {
                error
            } else if invalid {
                "The service returned an invalid response.".into()
            } else {
                value
                    .get("error")
                    .and_then(Json::as_str)
                    .unwrap_or("The service request failed.")
                    .into()
            };
            if tag == "queue" {
                self.queued = false;
            }
            if is_catalog_tag(&tag) {
                self.clear_catalog_staging();
            }
            if status == 401 {
                self.revoke_content(network);
                network.shutdown();
                self.authenticated = false;
                self.platform.close();
                self.identity.cancel();
                self.room_id.clear();
                self.worker_id.clear();
                self.queued = false;
                self.view.lobby = Lobby::default();
                self.view.party = Party::default();
                self.clear_catalog_staging();
                self.allow_loopback_content = false;
                self.view.screen = Screen::Browser;
                self.view.status =
                    "Steam authentication expired. Leave and open Multiplayer to reconnect.".into();
            }
            return;
        }
        if !is_catalog_tag(&tag) && !matches!(tag.as_str(), "directory" | "me") {
            self.view.error.clear();
        }
        match tag.as_str() {
            "auth" => {
                let token = value
                    .get("access_token")
                    .and_then(Json::as_str)
                    .unwrap_or("");
                let player = value.get("player_id").and_then(Json::as_str).unwrap_or("");
                if token.is_empty() || player != self.identity.steam_id() {
                    self.view.error = "The service returned an invalid Steam identity.".into();
                    return;
                }
                self.platform.set_token(token.into());
                self.player_id = player.into();
                self.authenticated = true;
                self.view.status = "Choose a race or create a custom match.".into();
                self.refresh(true);
            }
            _ if is_catalog_tag(&tag) => {
                if !self.stage_catalog_page(&tag, &value) {
                    self.view.error = "The service returned an invalid catalog.".into();
                    self.clear_catalog_staging();
                }
                return;
            }
            "directory" => {
                if !self.set_directory(&value) {
                    self.view.error = "The service returned an invalid directory.".into();
                }
                return;
            }
            "ready" => {
                self.view.lobby.ready = true;
                network.set_ready_intent(true);
            }
            "unready" => {
                self.view.lobby.ready = false;
                network.set_ready_intent(false);
            }
            "cancel_queue" | "leave_room" => {
                if tag == "cancel_queue" {
                    self.queued = false;
                }
                self.revoke_content(network);
                network.shutdown();
                self.room_id.clear();
                self.worker_id.clear();
                self.view.lobby = Lobby::default();
                self.view.screen = Screen::Browser;
                self.view.status = "Choose a race or create a custom match.".into();
            }
            _ => {}
        }
        if tag != "auth" {
            self.set_membership(network, &value, &tag);
        }
        // Background reads are scheduled together by `refresh`.  Their
        // completions must not turn that scheduled poll into an immediate
        // second batch while the other reads are still queued.
        if !is_catalog_tag(&tag) && !matches!(tag.as_str(), "auth" | "directory" | "me") {
            self.next_poll = Instant::now();
        }
    }

    fn clear_catalog_staging(&mut self) {
        self.catalog_staging = None;
        self.catalog_refresh_inflight = false;
    }

    fn stage_catalog_page(&mut self, tag: &str, value: &Json) -> bool {
        let Some(offset) = catalog_offset(tag) else {
            return false;
        };
        let Some(maps) = value.get("maps").and_then(Json::as_array) else {
            return false;
        };
        let Some(total) = value
            .get("total")
            .and_then(Json::as_u64)
            .and_then(|v| usize::try_from(v).ok())
        else {
            return false;
        };
        let Some(snapshot) = value.get("snapshot").and_then(Json::as_str) else {
            return false;
        };
        if total > MAX_CATALOG_ENTRIES
            || maps.len() > CATALOG_PAGE_LIMIT
            || !valid_snapshot(snapshot)
            || offset > total
        {
            return false;
        }
        let next = match value.get("next_offset") {
            Some(Json::Null) | None => None,
            Some(value) => value.as_u64().and_then(|v| usize::try_from(v).ok()),
        };
        if value.get("next_offset").is_some()
            && !value
                .get("next_offset")
                .is_some_and(|v| v.is_null() || v.is_u64())
        {
            return false;
        }
        let expected_end = offset.checked_add(maps.len()).filter(|end| *end <= total);
        let Some(end) = expected_end else {
            return false;
        };
        match next {
            Some(next) if next == end && next < total => {}
            None if end == total => {}
            _ => return false,
        }
        let staging = if offset == 0 {
            if self.catalog_staging.is_some() {
                return false;
            }
            CatalogStaging {
                snapshot: snapshot.into(),
                total,
                next_offset: 0,
                maps: BTreeMap::new(),
            }
        } else {
            let Some(current) = self.catalog_staging.take() else {
                return false;
            };
            if current.snapshot != snapshot
                || current.total != total
                || current.next_offset != offset
            {
                self.catalog_staging = Some(current);
                return false;
            }
            current
        };
        let mut staging = staging;
        for map in maps {
            let Some(id) = map.get("id").and_then(Json::as_str) else {
                return false;
            };
            let Some(revision) = map.get("revision").and_then(Json::as_str) else {
                return false;
            };
            let Some(name) = map.get("display_name").and_then(Json::as_str) else {
                return false;
            };
            if !valid_id(id)
                || revision.is_empty()
                || revision.len() > 128
                || name.is_empty()
                || name.len() > 512
            {
                return false;
            }
            let key = format!("{id}@{revision}");
            if staging.maps.contains_key(&key) {
                return false;
            }
            staging.maps.insert(
                key.clone(),
                (
                    CatalogMap {
                        id: id.into(),
                        revision: revision.into(),
                    },
                    Map {
                        id: key,
                        name: name.into(),
                    },
                ),
            );
        }
        staging.next_offset = end;
        if let Some(next) = next {
            self.catalog_staging = Some(staging);
            let next_tag = format!("catalog:{next}");
            if !self.send(
                &next_tag,
                "GET",
                &format!("/v1/catalog?offset={next}&limit={CATALOG_PAGE_LIMIT}"),
                json!({}),
            ) {
                self.clear_catalog_staging();
                return false;
            }
            return true;
        }
        if staging.maps.len() != total {
            return false;
        }
        let mut catalog = BTreeMap::new();
        let mut visible = Vec::with_capacity(staging.maps.len());
        for (key, (map, item)) in staging.maps {
            catalog.insert(key, map);
            visible.push(item);
        }
        self.catalog = catalog;
        self.view.maps = visible;
        self.clear_catalog_staging();
        true
    }
    fn set_directory(&mut self, value: &Json) -> bool {
        let Some(rooms) = value.get("rooms").and_then(Json::as_array) else {
            return false;
        };
        let mut visible = Vec::new();
        for room in rooms.iter().take(128) {
            let id = room.get("id").and_then(Json::as_str).unwrap_or("");
            if !valid_id(id) {
                continue;
            }
            let playlist = room
                .get("playlist")
                .and_then(Json::as_array)
                .and_then(|items| items.first());
            visible.push(Room {
                id: id.into(),
                name: text(room, "name"),
                map: playlist
                    .map(|v| text(v, "display_name"))
                    .unwrap_or_default(),
                mode: text(room, "mode"),
                phase: text(room, "phase"),
                players: number(room, "players"),
                max_players: number(room, "capacity"),
                ping: 0,
            });
        }
        self.view.rooms = visible;
        true
    }
    fn set_membership(&mut self, network: &mut NetworkManager, value: &Json, tag: &str) {
        if tag == "me" {
            self.view.party = Party::default();
            if let Some(party) = value.get("party").filter(|p| p.is_object()) {
                self.view.party = Party {
                    active: party.is_object(),
                    leader: party.get("leader").and_then(Json::as_str) == Some(&self.player_id),
                    ready: party
                        .get("own_ready")
                        .and_then(Json::as_bool)
                        .unwrap_or(false),
                    code: text(party, "invite_code"),
                    members: party
                        .get("players")
                        .and_then(Json::as_array)
                        .map_or(0, |v| v.len() as u32),
                    max_members: 4,
                };
            }
        }
        let Some(room) = value.get("room").filter(|r| r.is_object()) else {
            if tag == "me" && !self.room_id.is_empty() && !self.mutating {
                self.revoke_content(network);
                network.shutdown();
                self.room_id.clear();
                self.worker_id.clear();
                self.view.lobby = Lobby::default();
                self.view.screen = Screen::Browser;
                self.view.status =
                    "The lobby has closed. Choose a race or create a custom match.".into();
            }
            return;
        };
        let id = text(room, "id");
        if !valid_id(&id) {
            self.view.error = "The service returned an invalid room.".into();
            return;
        }
        self.room_id = id.clone();
        self.room_name = text(room, "name");
        let manifest = room
            .get("playlist")
            .and_then(Json::as_array)
            .and_then(|v| v.first());
        self.selected_map = manifest
            .map(|map| format!("{}@{}", text(map, "id"), text(map, "revision")))
            .unwrap_or_default();
        self.view.join_code = value
            .get("join_code")
            .and_then(Json::as_str)
            .unwrap_or_else(|| room.get("join_code").and_then(Json::as_str).unwrap_or(""))
            .into();
        let owner = value.get("owner_id").and_then(Json::as_str) == Some(&self.player_id);
        let ready = if tag == "me" {
            value
                .get("own_ready")
                .and_then(Json::as_bool)
                .unwrap_or(false)
        } else {
            self.view.lobby.ready
        };
        self.view.lobby = Lobby {
            active: true,
            owner,
            ready,
            can_start: owner
                && value
                    .get("can_start")
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
            private_room: !room.get("public").and_then(Json::as_bool).unwrap_or(false),
            editable: text(room, "phase") == "waiting",
            id,
            name: self.room_name.clone(),
            map_id: self.selected_map.clone(),
            rules: if text(room, "mode") == "one_life" {
                Rules::OneLife
            } else {
                Rules::Retry
            },
            players: number(room, "players"),
            max_players: number(room, "capacity"),
        };
        network.set_ready_intent(self.view.lobby.ready);
        self.view.screen = Screen::Lobby;
        self.queued = false;
        self.view.status = format!("Room: {} · {}", self.room_name, text(room, "phase"));
        if let Some(assignment) = worker_assignment(value) {
            let worker_changed = assignment.instance_id != self.worker_id;
            // A room can be reassigned while the current ENet peer is still
            // active. Keep the worker identity tied to the membership reply,
            // not to the old socket, or the client remains on a retired relay.
            if worker_changed || !network.is_active() {
                if network.is_active() {
                    network.shutdown();
                }
                self.worker_id = assignment.instance_id;
                if !network.initialize(
                    &assignment.ip,
                    assignment.port,
                    &self.display_name,
                    &assignment.token,
                ) {
                    self.view.error = network.get_last_error().to_owned();
                }
                // `initialize` resets network session state, including the
                // ready intent just reconciled from this membership response.
                network.set_ready_intent(self.view.lobby.ready);
                self.prepared_manifest.clear();
            }
        }
        if let Some(manifest) = manifest {
            self.prepare_content(network, manifest);
        }
    }
    fn prepare_content(&mut self, network: &mut NetworkManager, manifest: &Json) {
        let serialized = manifest.to_string();
        if serialized.is_empty() || serialized == self.prepared_manifest {
            return;
        }
        self.prepared_manifest = serialized;
        self.content_failed = false;
        self.approved_metadata = ApprovedMapMetadata::default();
        network.set_approved_map(ApprovedMapMetadata::default());
        self.content_generation = self.content_generation.wrapping_add(1);
        self.content.cancel(self.content_generation);
        let id = text(manifest, "id");
        let revision = text(manifest, "revision");
        let mut content_hash = text(manifest, "sha256");
        content_hash.make_ascii_lowercase();
        if !valid_id(&id) || revision.is_empty() || !ContentCache::valid_sha256(&content_hash) {
            self.content_failed = true;
            self.view.error = "The selected map has no valid immutable content identity.".into();
            return;
        }
        let custom = manifest
            .get("custom_content")
            .and_then(Json::as_bool)
            .unwrap_or(false)
            || !text(manifest, "download_url").is_empty();
        let mut approved = ApprovedMapMetadata {
            id: id.clone(),
            revision,
            content_hash: content_hash.clone(),
            build_identifier: text(manifest, "build_identifier"),
            custom_content: custom,
            ..ApprovedMapMetadata::default()
        };
        approved.expected_start_present = vector3(
            manifest.get("start"),
            &mut approved.expected_start_x,
            &mut approved.expected_start_y,
            &mut approved.expected_start_z,
        ) && vector3(
            manifest.get("rotation"),
            &mut approved.expected_pitch,
            &mut approved.expected_yaw,
            &mut approved.expected_roll,
        );
        self.approved_metadata = approved.clone();
        network.set_approved_map(approved);
        let max = number(manifest, "max_bytes") as u64;
        let request = Manifest::new(text(manifest, "download_url"), content_hash, max)
            .with_loopback_http(self.allow_loopback_content);
        let levels = std::env::current_exe().ok().and_then(|path| {
            path.parent()?
                .parent()?
                .parent()
                .map(|root| root.join("Content").join("external").join("levels"))
        });
        let queued = if custom {
            self.view.status = "Downloading and validating the approved map…".into();
            self.content
                .download(self.content_generation, request, levels)
        } else if let Some(levels) = levels {
            self.view.status = "Verifying installed campaign content…".into();
            self.content.verify_local(
                self.content_generation,
                levels.join(format!("{id}.csv")),
                request,
            )
        } else {
            false
        };
        if !queued {
            self.content_failed = true;
            self.view.error = "The approved map manifest cannot be downloaded safely.".into();
        }
    }
    fn update_settings(&mut self, action: Action) {
        if self.room_id.is_empty() {
            return;
        }
        if matches!(action.kind, ActionKind::SelectMap | ActionKind::RandomMap)
            && (!self.view.actions_available || !self.view.lobby.owner || !self.view.lobby.editable)
        {
            self.view.error =
                "Only the room owner can change maps while the room is waiting.".into();
            return;
        }
        let selected = if action.kind == ActionKind::SelectMap {
            action.value
        } else if action.kind == ActionKind::RandomMap {
            let current_id = self
                .catalog
                .get(&self.selected_map)
                .map(|map| map.id.as_str())
                .unwrap_or("");
            let mut seen = std::collections::BTreeSet::new();
            let candidates = self
                .view
                .maps
                .iter()
                .filter_map(|item| self.catalog.get(&item.id))
                .filter(|map| map.id != current_id && seen.insert(map.id.clone()))
                .collect::<Vec<_>>();
            if candidates.is_empty() {
                self.view.error = if current_id.is_empty() {
                    "No valid approved map is available to choose."
                } else {
                    "No other approved map is available."
                }
                .into();
                return;
            }
            use std::hash::{BuildHasher, Hasher};
            let index = std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish() as usize
                % candidates.len();
            candidates[index].id.clone() + "@" + &candidates[index].revision
        } else {
            self.selected_map.clone()
        };
        let Some(map) = self.catalog.get(&selected) else {
            return;
        };
        let rules = if action.kind == ActionKind::SetMode {
            action.rules
        } else {
            self.view.lobby.rules
        };
        let public = if action.kind == ActionKind::TogglePrivacy {
            self.view.lobby.private_room
        } else {
            !self.view.lobby.private_room
        };
        self.send("settings", "PUT", &format!("/v1/rooms/{}/settings", self.room_id), json!({"name":self.room_name,"public":public,"mode":if rules==Rules::OneLife{"one_life"}else{"retry"},"playlist":[{"id":map.id,"revision":map.revision}]}));
    }
    fn publish_network(&mut self, network: &NetworkManager) {
        if network.is_managed_match() {
            match network.match_phase() {
                3 | 4 => {
                    self.view.status = if network.clock_ready() {
                        format!(
                            "Starting in {:.1} s",
                            network.phase_remaining_seconds().max(0.0)
                        )
                    } else {
                        "Synchronizing the race clock…".into()
                    }
                }
                5 => {
                    self.view.screen = Screen::Racing;
                    self.view.status = if network.clock_ready() {
                        format!(
                            "Race {:.1} s · {}",
                            network.race_time_seconds().max(0.0),
                            self.game_status
                        )
                    } else {
                        "Clock synchronization stale; waiting for the server.".into()
                    };
                }
                6 => {
                    self.view.screen = Screen::Results;
                    self.view.status = "Round complete. Vote for the next approved map.".into();
                }
                _ if !self.game_status.is_empty() => self.view.status = self.game_status.clone(),
                _ => {}
            }
        }
    }
}

fn bounded_configuration(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(8193).read_to_end(&mut bytes)?;
    if bytes.len() > 8192 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Client configuration exceeds limit.",
        ));
    }
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}
fn normalize_display_name(source: &str) -> String {
    let trimmed = source.trim_matches(|c: char| {
        c == ' '
            || matches!(
                c,
                '\u{85}'
                    | '\u{a0}'
                    | '\u{1680}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202f}'
                    | '\u{205f}'
                    | '\u{3000}'
            )
            || ('\u{2000}'..='\u{200a}').contains(&c)
    });
    let mut length = trimmed.len().min(32);
    while !trimmed.is_char_boundary(length) {
        length -= 1;
    }
    let result = trimmed[..length].to_owned();
    if crate::network::valid_player_name(&result) {
        result
    } else {
        String::new()
    }
}
fn valid_steam_id(id: &str) -> bool {
    id.len() == 17 && id.starts_with("7656119") && id.bytes().all(|b| b.is_ascii_digit())
}
struct WorkerAssignment {
    instance_id: String,
    ip: String,
    port: u16,
    token: String,
}
fn worker_assignment(value: &Json) -> Option<WorkerAssignment> {
    let worker = value.get("room")?.get("worker")?;
    let instance_id = text(worker, "instance_id");
    let ip = text(worker, "ip");
    let token = text(value, "admission_token");
    let port = u16::try_from(number(worker, "port")).ok()?;
    if !valid_id(&instance_id)
        || ip.is_empty()
        || port == 0
        || token.is_empty()
        || token.len() > crate::protocol::MAX_ADMISSION_TOKEN_BYTES
    {
        return None;
    }
    Some(WorkerAssignment {
        instance_id,
        ip,
        port,
        token,
    })
}
fn text(value: &Json, key: &str) -> String {
    value
        .get(key)
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned()
}
fn number(value: &Json, key: &str) -> u32 {
    value
        .get(key)
        .and_then(Json::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}
fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn is_catalog_tag(tag: &str) -> bool {
    catalog_offset(tag).is_some()
}
fn catalog_offset(tag: &str) -> Option<usize> {
    tag.strip_prefix("catalog:")?.parse().ok()
}
fn valid_snapshot(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
fn is_loopback_http(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "::1"))
}
fn vector3(value: Option<&Json>, x: &mut f32, y: &mut f32, z: &mut f32) -> bool {
    let Some(values) = value.and_then(Json::as_array) else {
        return false;
    };
    if values.len() != 3 {
        return false;
    }
    let Some(a) = values[0].as_f64() else {
        return false;
    };
    let Some(b) = values[1].as_f64() else {
        return false;
    };
    let Some(c) = values[2].as_f64() else {
        return false;
    };
    if !a.is_finite()
        || !b.is_finite()
        || !c.is_finite()
        || a.abs() > 2_200_000_000.0
        || b.abs() > 2_200_000_000.0
        || c.abs() > 2_200_000_000.0
    {
        return false;
    }
    *x = a as f32;
    *y = b as f32;
    *z = c as f32;
    true
}

#[cfg(test)]
#[path = "../../tests/unit/ui/menu_manager.rs"]
mod tests;
