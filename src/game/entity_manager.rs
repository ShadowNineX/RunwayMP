use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::protocol::{CarBumpPacket, PlayerPacket, SpawnGrantPacket, VehicleAnimation};
use crate::unreal::{Arg, Object, Value, find, find_first, hook, log, set_event_policy, spawn};

use super::{
    Anchor, Animation, ApprovedMap, GameStatus, LocalCollisionSettings, Pose, RemoteHud,
    RemotePacket, RuleSet, SpawnGrant, Vec3, apply_animation, apply_appearance, apply_bump,
    can_bump, capture_animation, capture_appearance, capture_wheels, configure_remote_collision,
    set_remote_collision_enabled, wheel_velocities,
};

const DISCOVERY_INTERVAL: Duration = Duration::from_millis(500);
const REMOTE_TIMEOUT: Duration = Duration::from_millis(2500);
const SEND_INTERVAL: Duration = Duration::from_millis(33);
const GHOST_LIFETIME: f32 = 4.0;

fn grant_is_current(
    grant: SpawnGrant,
    epoch: u32,
    round: u32,
    generation: u32,
    anchor_verified: bool,
) -> bool {
    anchor_verified
        && grant.map_epoch == epoch
        && grant.round_id == round
        && grant.spawn_generation == generation
}

fn input_action(held: bool, may_drive: bool) -> Option<&'static str> {
    match (held, may_drive) {
        (false, false) => Some("DisableInput"),
        (true, true) => Some("EnableInput"),
        _ => None,
    }
}

/// A managed round must never become native-ready until the pawn that will
/// receive its server grant belongs to the current world.  A valid weak
/// handle can still refer to the previous world during travel.
fn local_car_ready_for_gameplay(car_valid: bool, same_world: bool) -> bool {
    car_valid && same_world
}

fn native_load_binding_matches(
    session_id: &str,
    map: &ApprovedMap,
    requested: &str,
    current_native_id: &str,
) -> bool {
    !session_id.is_empty()
        && map.content_verified
        && map.id == session_id
        && map.native_id == current_native_id
        && requested == format!("{}:{}", map.native_id, map.content_hash)
}

/// The narrow gameplay view of the transport.  `NetworkManager` implements
/// this in the network layer; keeping it here means the game policy remains
/// unit-testable without ENet or an Unreal process.
pub trait NetworkPort {
    fn poll_game_packets(&mut self) -> (Vec<PlayerPacket>, Vec<u32>);
    fn connected(&self) -> bool;
    fn has_session(&self) -> bool;
    fn managed_match(&self) -> bool;
    fn host(&self) -> bool;
    fn session_epoch(&self) -> u32;
    fn session_map(&self) -> &str;
    fn approved_map(&self) -> ApprovedMap;
    fn rules(&self) -> RuleSet;
    fn start_allowed(&self) -> bool;
    fn one_life_match(&self) -> bool;
    fn round_id(&self) -> u32;
    fn spawn_generation(&self) -> u32;
    fn level_time_seconds(&self) -> f64;
    fn take_local_correction(&mut self) -> Option<PlayerPacket>;
    fn take_spawn_grant(&mut self) -> Option<SpawnGrantPacket>;
    fn take_car_bumps(&mut self) -> Vec<CarBumpPacket>;
    fn player_name(&self, player_id: u32) -> String;
    fn player_appearance(&self, player_id: u32) -> String;
    fn set_appearance(&mut self, appearance: String);
    fn send_local_transform(
        &mut self,
        epoch: u32,
        origin: [i32; 3],
        pose: Pose,
        progress: f32,
        animation: VehicleAnimation,
    );
    fn select_map(&mut self, id: String);
    fn set_native_start_anchor_verified(&mut self, verified: bool);
    fn set_native_finish_hook_supported(&mut self, supported: bool);
    fn report_native_ready(&mut self) -> bool;
    fn request_retry(&mut self);
    fn report_death(&mut self);
    fn report_finish(&mut self);
}

#[derive(Clone, Copy, Debug)]
struct RemoteActor {
    object: Object,
    collision_enabled: bool,
    collision_configured: bool,
    next_collision_attempt: Instant,
}

#[derive(Debug)]
struct RemoteState {
    packet: RemotePacket,
    last_received: Instant,
    next_spawn_attempt: Instant,
    next_identity_refresh: Instant,
    next_cosmetic_refresh: Instant,
    display_name: String,
    appearance: String,
    attempted_appearance: String,
    appearance_applied: bool,
    appearance_attempts: u8,
    next_appearance_attempt: Instant,
    contact: crate::network::RemoteContact,
    wheel_contact: crate::network::WheelContactEstimator,
    motion: crate::network::RemoteMotion,
}

/// Native callback dispatched by the C++ UE4SS adapter.
#[derive(Clone, Copy, Debug)]
pub struct GameEvent {
    pub object: Object,
    pub name: &'static str,
}

/// Rust-owned game coordinator. All calls occur on UE4SS's game thread.
#[derive(Debug)]
pub struct EntityManager {
    status: GameStatus,
    active_level: String,
    world: Object,
    controller: Object,
    game_instance: Object,
    game_mode: Object,
    local_car: Object,
    ghost_class: Object,
    ghost_manager: Object,
    hud: RemoteHud,
    remotes: HashMap<u32, RemoteState>,
    actors: HashMap<u32, RemoteActor>,
    scalar_speeds: HashMap<Object, Option<f64>>,
    epoch: u32,
    synchronized: bool,
    gameplay_ready: bool,
    was_connected: bool,
    was_host: bool,
    host_map_choice_allowed: bool,
    last_announced_map: String,
    managed_input_held: bool,
    managed_input_car: Object,
    managed_input_controller: Object,
    native_start_anchor_verified: bool,
    native_load_deadline: Option<Instant>,
    native_load_epoch: u32,
    native_load_timed_out: bool,
    next_managed_travel_attempt: Option<Instant>,
    requested_travel: String,
    pending_spawn: Option<SpawnGrant>,
    authorized_spawn: Option<(u32, u32)>,
    reset_spawn: Option<(u32, u32)>,
    allow_managed_reset: bool,
    finish_hook_ready: bool,
    race_menu_requested: bool,
    pending_retry_or_death: bool,
    pending_finish: bool,
    managed_match: bool,
    start_allowed: bool,
    one_life_match: bool,
    practice_tainted: bool,
    timer_original: Option<(f32, f32)>,
    timer_instance: Object,
    deleter_original: Option<bool>,
    deleter_controller: Object,
    deleter_enable_pending: bool,
    stopwatch_text: Object,
    stopwatch_visibility: Option<i32>,
    last_discovery: Option<Instant>,
    last_send: Option<Instant>,
    last_lifetime_refresh: Option<Instant>,
    last_appearance_capture: Option<Instant>,
    motion_origin: Instant,
    local_collision: LocalCollisionSettings,
    bump_allowance: f32,
    last_visual_update: Option<Instant>,
    bump_needs_rearm: bool,
    bump_ready_after: Instant,
    discard_local_correction: bool,
    shared_level_seconds: f64,
    shared_level_sample: Option<Instant>,
    session_active: bool,
    session_map_id: String,
    approved_map_id: String,
    approved_native_id: String,
    approved_content_hash: String,
    approved_content_verified: bool,
    last_hook_attempt: Option<Instant>,
    next_anchor_check: Option<Instant>,
    next_ghost_resolve: Option<Instant>,
    next_ghost_manager_resolve: Option<Instant>,
    next_deleter_resolve: Option<Instant>,
    next_stopwatch_resolve: Option<Instant>,
    in_update: bool,
}

impl Default for EntityManager {
    fn default() -> Self {
        Self {
            status: GameStatus::default(),
            active_level: String::new(),
            world: Object::default(),
            controller: Object::default(),
            game_instance: Object::default(),
            game_mode: Object::default(),
            local_car: Object::default(),
            ghost_class: Object::default(),
            ghost_manager: Object::default(),
            hud: RemoteHud::default(),
            remotes: HashMap::new(),
            actors: HashMap::new(),
            scalar_speeds: HashMap::new(),
            epoch: 0,
            synchronized: false,
            gameplay_ready: false,
            was_connected: false,
            was_host: false,
            host_map_choice_allowed: false,
            last_announced_map: String::new(),
            managed_input_held: false,
            managed_input_car: Object::default(),
            managed_input_controller: Object::default(),
            native_start_anchor_verified: false,
            native_load_deadline: None,
            native_load_epoch: 0,
            native_load_timed_out: false,
            next_managed_travel_attempt: None,
            requested_travel: String::new(),
            pending_spawn: None,
            authorized_spawn: None,
            reset_spawn: None,
            race_menu_requested: false,
            allow_managed_reset: false,
            finish_hook_ready: false,
            pending_retry_or_death: false,
            pending_finish: false,
            managed_match: false,
            start_allowed: false,
            one_life_match: false,
            practice_tainted: false,
            timer_original: None,
            timer_instance: Object::default(),
            deleter_original: None,
            deleter_controller: Object::default(),
            deleter_enable_pending: false,
            stopwatch_text: Object::default(),
            stopwatch_visibility: None,
            last_discovery: None,
            last_send: None,
            last_lifetime_refresh: None,
            last_appearance_capture: None,
            motion_origin: Instant::now(),
            local_collision: LocalCollisionSettings::default(),
            bump_allowance: 300.0,
            last_visual_update: None,
            bump_needs_rearm: true,
            bump_ready_after: Instant::now(),
            discard_local_correction: false,
            shared_level_seconds: -1.0,
            shared_level_sample: None,
            session_active: false,
            session_map_id: String::new(),
            approved_map_id: String::new(),
            approved_native_id: String::new(),
            approved_content_hash: String::new(),
            approved_content_verified: false,
            last_hook_attempt: None,
            next_anchor_check: None,
            next_ghost_resolve: None,
            next_ghost_manager_resolve: None,
            next_deleter_resolve: None,
            next_stopwatch_resolve: None,
            in_update: false,
        }
    }
}

impl EntityManager {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn game_status(&self) -> &GameStatus {
        &self.status
    }
    pub fn take_race_menu_toggle(&mut self) -> bool {
        std::mem::take(&mut self.race_menu_requested)
    }
    pub fn enqueue_retry_or_death(&mut self) {
        self.pending_retry_or_death = true;
    }
    pub fn enqueue_finish(&mut self) {
        self.pending_finish = true;
    }
    pub fn enqueue_race_menu_toggle(&mut self) {
        self.race_menu_requested = true;
    }

    /// Disables every remote actor independently.  An invalid weak handle never
    /// prevents the remaining actors from being made non-collidable.
    pub fn emergency_disable_contacts(&mut self) {
        for actor in self.actors.values_mut() {
            if actor.object.valid() {
                let _ = actor.object.invoke(
                    "SetActorEnableCollision",
                    &[Arg::bool("bNewActorEnableCollision", false)],
                );
            }
            actor.collision_enabled = false;
        }
    }

    pub fn emergency_restore_collision(&mut self) {
        self.local_collision.restore_local();
    }

    fn restore_server_rules(&mut self) {
        if let Some(ambience) = self.deleter_original.take()
            && self.deleter_controller.valid()
        {
            let _ = self
                .deleter_controller
                .set("ambienceMode", Value::Bool(ambience));
        }
        self.deleter_enable_pending = false;
        self.deleter_controller = Object::default();
        if let Some((timer, elapsed)) = self.timer_original.take()
            && self.timer_instance.valid()
        {
            let _ = self.timer_instance.set("playerTimer", Value::F32(timer));
            let _ = self
                .timer_instance
                .set("timerElapsedTimeSinceLastFrame", Value::F32(elapsed));
        }
        self.timer_instance = Object::default();
        if let Some(visibility) = self.stopwatch_visibility.take()
            && self.stopwatch_text.valid()
        {
            let _ = self
                .stopwatch_text
                .invoke("SetVisibility", &[Arg::int("InVisibility", visibility)]);
        }
        self.stopwatch_text = Object::default();
        if self.managed_input_held
            && self.managed_input_car.valid()
            && self.managed_input_controller.valid()
        {
            let _ = self.managed_input_car.invoke(
                "EnableInput",
                &[Arg::object(
                    "PlayerController",
                    self.managed_input_controller,
                )],
            );
        }
        self.managed_input_held = false;
        self.managed_input_car = Object::default();
        self.managed_input_controller = Object::default();
    }

    /// Drops captures from a replaced world/level without writing their old
    /// values into a new world. Native reset alone rebuilds the deleter safely.
    fn discard_server_rules(&mut self) {
        self.deleter_original = None;
        self.deleter_controller = Object::default();
        self.deleter_enable_pending = false;
        self.timer_original = None;
        self.timer_instance = Object::default();
        self.stopwatch_visibility = None;
        self.stopwatch_text = Object::default();
        if self.managed_input_held
            && self.managed_input_car.valid()
            && self.managed_input_controller.valid()
        {
            let _ = self.managed_input_car.invoke(
                "EnableInput",
                &[Arg::object(
                    "PlayerController",
                    self.managed_input_controller,
                )],
            );
        }
        self.managed_input_held = false;
        self.managed_input_car = Object::default();
        self.managed_input_controller = Object::default();
    }

    /// Must be called from the game thread before the Rust client is dropped.
    pub fn shutdown(&mut self) {
        self.emergency_disable_contacts();
        self.emergency_restore_collision();
        self.restore_server_rules();
        for (_, actor) in self.actors.drain() {
            if actor.object.valid() {
                let _ = actor.object.invoke("K2_DestroyActor", &[]);
            }
        }
        self.remotes.clear();
        self.hud.clear();
        set_event_policy(0);
    }

    /// Idempotent game-thread fault unwind. Keep the taint policy alive so a
    /// modified run cannot publish a native leaderboard result after a fault.
    pub fn fault_cleanup(&mut self) {
        self.emergency_disable_contacts();
        self.emergency_restore_collision();
        self.restore_server_rules();
        for (_, actor) in self.actors.drain() {
            if actor.object.valid() {
                let _ = actor.object.invoke("K2_DestroyActor", &[]);
            }
        }
        self.remotes.clear();
        self.hud.clear();
        self.managed_match = false;
        self.synchronized = false;
        self.gameplay_ready = false;
        self.managed_input_held = false;
        self.start_allowed = false;
        self.session_active = false;
        self.allow_managed_reset = false;
        self.native_start_anchor_verified = false;
        self.native_load_deadline = None;
        self.native_load_timed_out = false;
        self.requested_travel.clear();
        self.pending_spawn = None;
        self.authorized_spawn = None;
        self.reset_spawn = None;
        self.pending_retry_or_death = false;
        self.pending_finish = false;
        self.race_menu_requested = false;
        self.shared_level_seconds = -1.0;
        self.shared_level_sample = None;
        set_event_policy(if self.practice_tainted { 2 } else { 0 });
    }

    fn queue_same_world_rule_restore(&mut self) {
        if self.deleter_original.is_some() && self.deleter_controller.valid() {
            self.deleter_enable_pending = true;
        } else {
            self.deleter_original = None;
            self.deleter_controller = Object::default();
            self.deleter_enable_pending = false;
        }
        if let Some((timer, elapsed)) = self.timer_original.take()
            && self.timer_instance.valid()
        {
            let _ = self.timer_instance.set("playerTimer", Value::F32(timer));
            let _ = self
                .timer_instance
                .set("timerElapsedTimeSinceLastFrame", Value::F32(elapsed));
        }
        self.timer_instance = Object::default();
        if let Some(visibility) = self.stopwatch_visibility.take()
            && self.stopwatch_text.valid()
        {
            let _ = self
                .stopwatch_text
                .invoke("SetVisibility", &[Arg::int("InVisibility", visibility)]);
        }
        self.stopwatch_text = Object::default();
        if self.managed_input_held
            && self.managed_input_car.valid()
            && self.managed_input_controller.valid()
        {
            let _ = self.managed_input_car.invoke(
                "EnableInput",
                &[Arg::object(
                    "PlayerController",
                    self.managed_input_controller,
                )],
            );
        }
        self.managed_input_held = false;
        self.managed_input_car = Object::default();
        self.managed_input_controller = Object::default();
    }

    fn reset_world_state<N: NetworkPort>(&mut self, net: &mut N, same_world: bool) {
        if same_world {
            self.queue_same_world_rule_restore();
        } else {
            self.discard_server_rules();
        }
        self.clear_world_replication();
        if !same_world {
            self.practice_tainted = false;
        }
        self.publish_event_policy(false);
        net.set_native_start_anchor_verified(false);
        net.set_native_finish_hook_supported(false);
    }

    fn clear_world_replication(&mut self) {
        self.emergency_disable_contacts();
        for (_, actor) in self.actors.drain() {
            if actor.object.valid() {
                let _ = actor.object.invoke("K2_DestroyActor", &[]);
            }
        }
        self.remotes.clear();
        self.hud.clear();
        self.scalar_speeds.clear();
        self.synchronized = false;
        self.gameplay_ready = false;
        self.native_start_anchor_verified = false;
        self.next_anchor_check = None;
        self.next_ghost_resolve = None;
        self.next_ghost_manager_resolve = None;
        self.next_deleter_resolve = None;
        self.next_stopwatch_resolve = None;
        self.pending_spawn = None;
        self.authorized_spawn = None;
        self.reset_spawn = None;
        self.ghost_class = Object::default();
        self.ghost_manager = Object::default();
        self.last_appearance_capture = None;
        self.last_visual_update = None;
        self.last_send = None;
        self.last_lifetime_refresh = None;
        self.shared_level_seconds = -1.0;
        self.shared_level_sample = None;
        self.allow_managed_reset = false;
        self.pending_retry_or_death = false;
        self.pending_finish = false;
        self.race_menu_requested = false;
        self.discard_local_correction = true;
        self.local_collision.restore_local();
        self.bump_needs_rearm = true;
        self.bump_allowance = 300.0;
    }

    fn status(&mut self, value: impl Into<String>) {
        let mut text = value.into();
        if self.deleter_original.is_some() {
            text.push_str(" | Deleter disabled");
        }
        if self.timer_original.is_some() {
            text.push_str(" | Timer disabled");
        }
        if self.practice_tainted {
            text.push_str(" | Practice run; leaderboard off");
        }
        self.status = GameStatus {
            level_name: self.active_level.clone(),
            status: text,
            remote_visible_count: self.actors.values().filter(|a| a.object.valid()).count() as u32,
            gameplay_ready: self.gameplay_ready,
        };
    }

    fn discover<N: NetworkPort>(&mut self, net: &mut N, now: Instant) -> bool {
        let lookup_due = self
            .last_discovery
            .is_none_or(|at| now.duration_since(at) >= DISCOVERY_INTERVAL);
        if lookup_due {
            self.last_discovery = Some(now);
            self.controller = find_first("PC_MainMenu_C");
            if !self.controller.valid() {
                self.controller = find_first("PlayerController");
            }
        }
        if !self.controller.valid() {
            return false;
        }
        // Only global searches are throttled. A native reset can replace the
        // pawn between consecutive ticks, so owner-derived references must
        // be refreshed before applying an authoritative spawn grant.
        let current_world = self.controller.world();
        if !self.world.is_null() && current_world != self.world {
            self.reset_world_state(net, false);
        }
        self.world = current_world;
        let gameplay = find("/Script/Engine.Default__GameplayStatics");
        self.game_instance = gameplay
            .call(
                "GetGameInstance",
                &[Arg::object("WorldContextObject", self.world)],
                "ReturnValue",
            )
            .and_then(|value| value.object())
            .unwrap_or_default();
        self.game_mode = gameplay
            .call(
                "GetGameMode",
                &[Arg::object("WorldContextObject", self.world)],
                "ReturnValue",
            )
            .and_then(|value| value.object())
            .unwrap_or_default();
        self.local_car = self.controller.get_object("carRef");
        if !self.local_car.valid() {
            self.local_car = self
                .controller
                .call("K2_GetPawn", &[], "ReturnValue")
                .and_then(|v| v.object())
                .unwrap_or_default();
        }
        self.world.valid()
            && self.game_instance.valid()
            && self.controller.world() == self.world
            && (!self.game_mode.valid() || self.game_mode.world() == self.world)
    }

    fn update_server_rules<N: NetworkPort>(&mut self, net: &N) {
        let now = Instant::now();
        let rules = net.rules();
        if rules.car_bumps_enabled {
            self.practice_tainted = true;
        }
        if !rules.deleter_enabled {
            let deleter = if self.deleter_controller.valid()
                && self.deleter_controller.world() == self.world
            {
                self.deleter_controller
            } else {
                if self
                    .next_deleter_resolve
                    .is_none_or(|deadline| now >= deadline)
                {
                    self.next_deleter_resolve = Some(now + DISCOVERY_INTERVAL);
                    find_first("deleterController_C")
                } else {
                    Object::default()
                }
            };
            if deleter.valid() && deleter.world() == self.world {
                if self.deleter_controller != deleter {
                    self.deleter_original = None;
                }
                self.deleter_controller = deleter;
                self.deleter_enable_pending = false;
                if self.deleter_original.is_none() {
                    self.deleter_original = deleter.get_bool("ambienceMode");
                }
                let _ = deleter.invoke("disableDeleterForAmbienceMode", &[]);
                self.practice_tainted = true;
            }
        } else if self.deleter_original.is_some() {
            self.deleter_enable_pending = true;
        }
        if !rules.timer_enabled && self.game_instance.valid() {
            if self.timer_original.is_some() && self.timer_instance != self.game_instance {
                self.restore_timer();
            }
            if self.timer_original.is_none() {
                self.timer_original = self.game_instance.get_float("playerTimer").zip(
                    self.game_instance
                        .get_float("timerElapsedTimeSinceLastFrame"),
                );
                self.timer_instance = self.game_instance;
            }
            if (!self.stopwatch_text.valid() || self.stopwatch_text.world() != self.world)
                && self
                    .next_stopwatch_resolve
                    .is_none_or(|deadline| now >= deadline)
            {
                self.next_stopwatch_resolve = Some(now + DISCOVERY_INTERVAL);
                let hud = find_first("playerWidget_C");
                let stopwatch = hud.get_object("stopWatchTimeDisplayText");
                if stopwatch.valid() && stopwatch.world() == self.world {
                    self.stopwatch_visibility = stopwatch.get_int("Visibility");
                    self.stopwatch_text = stopwatch;
                }
            }
            let _ = self.game_instance.set("playerTimer", Value::F32(0.0));
            let _ = self
                .game_instance
                .set("timerElapsedTimeSinceLastFrame", Value::F32(0.0));
            self.practice_tainted = true;
            let _ = self
                .stopwatch_text
                .invoke("SetVisibility", &[Arg::int("InVisibility", 1)]);
        } else {
            self.restore_timer();
        }
    }

    fn restore_timer(&mut self) {
        if let Some((timer, elapsed)) = self.timer_original.take()
            && self.timer_instance.valid()
        {
            let _ = self.timer_instance.set("playerTimer", Value::F32(timer));
            let _ = self
                .timer_instance
                .set("timerElapsedTimeSinceLastFrame", Value::F32(elapsed));
        }
        self.timer_instance = Object::default();
        if let Some(visibility) = self.stopwatch_visibility.take()
            && self.stopwatch_text.valid()
        {
            let _ = self
                .stopwatch_text
                .invoke("SetVisibility", &[Arg::int("InVisibility", visibility)]);
        }
        self.stopwatch_text = Object::default();
    }

    fn accept_packet(&mut self, packet: PlayerPacket, received: Instant) {
        let motion_time = received.duration_since(self.motion_origin).as_secs_f64();
        let converted = RemotePacket {
            player_id: packet.player_id,
            sequence: packet.sequence,
            map_epoch: packet.map_epoch,
            origin: [packet.origin_x, packet.origin_y, packet.origin_z],
            pose: Pose {
                position: Vec3 {
                    x: packet.pos_x,
                    y: packet.pos_y,
                    z: packet.pos_z,
                },
                rotation: Vec3 {
                    x: packet.pitch,
                    y: packet.yaw,
                    z: packet.roll,
                },
                progress: packet.progress,
            },
            animation: Animation {
                wheel_z: packet.animation.wheel_z,
                wheel_spin: packet.animation.wheel_spin,
                wheel_hover: packet.animation.wheel_hover,
                wheel_steer: packet.animation.wheel_steer,
                drift_lift: packet.animation.drift_lift,
                drift_bounce: packet.animation.drift_bounce,
                body_roll: packet.animation.body_roll,
                body_pitch: packet.animation.body_pitch,
                flags: packet.animation.flags,
            },
            round_id: packet.round_id,
            spawn_generation: packet.spawn_generation,
        };
        if !converted.is_usable_for(self.epoch) {
            return;
        }
        match self.remotes.get_mut(&converted.player_id) {
            Some(state) if !converted.is_newer_than(state.packet.sequence) => {}
            Some(state) => {
                state.packet = converted;
                state.last_received = received;
                state.motion.push(&packet, motion_time);
            }
            None => {
                self.remotes.insert(
                    converted.player_id,
                    RemoteState {
                        packet: converted,
                        last_received: received,
                        next_spawn_attempt: received,
                        next_identity_refresh: received,
                        next_cosmetic_refresh: received,
                        display_name: String::new(),
                        appearance: String::new(),
                        attempted_appearance: String::new(),
                        appearance_applied: false,
                        appearance_attempts: 0,
                        next_appearance_attempt: received,
                        contact: crate::network::RemoteContact::default(),
                        wheel_contact: crate::network::WheelContactEstimator::default(),
                        motion: {
                            let mut motion = crate::network::RemoteMotion::default();
                            motion.push(&packet, motion_time);
                            motion
                        },
                    },
                );
            }
        }
    }

    fn expire_stale(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .remotes
            .iter()
            .filter_map(|(&id, state)| {
                (now.duration_since(state.last_received) >= REMOTE_TIMEOUT).then_some(id)
            })
            .collect();
        for id in expired {
            self.remove_remote(id);
        }
    }

    fn remove_remote(&mut self, id: u32) {
        self.remotes.remove(&id);
        self.hud.remove(id);
        if let Some(actor) = self.actors.remove(&id)
            && actor.object.valid()
        {
            let _ = actor.object.invoke("K2_DestroyActor", &[]);
        }
    }

    fn resolve_ghost_class(&mut self) {
        if self.ghost_class.valid() {
            return;
        }
        let now = Instant::now();
        if self
            .next_ghost_resolve
            .is_some_and(|deadline| now < deadline)
        {
            return;
        }
        self.next_ghost_resolve = Some(now + DISCOVERY_INTERVAL);
        self.ghost_class = find("/Game/ghosts/ghostCar.ghostCar_C");
        if !self.ghost_class.valid() {
            self.ghost_class = find("/Game/ghosts/ghostCar.ghostCar.GeneratedClass");
        }
    }

    fn resolve_ghost_manager(&mut self) {
        if self.ghost_manager.valid() && self.ghost_manager.world() == self.world {
            return;
        }
        let now = Instant::now();
        if self
            .next_ghost_manager_resolve
            .is_some_and(|deadline| now < deadline)
        {
            return;
        }
        self.next_ghost_manager_resolve = Some(now + DISCOVERY_INTERVAL);
        self.ghost_manager = find_first("ghostManager_C");
        if self.ghost_manager.world() != self.world {
            self.ghost_manager = Object::default();
        }
    }

    fn install_native_hooks(&mut self, now: Instant) {
        if self
            .last_hook_attempt
            .is_some_and(|last| now.duration_since(last) < DISCOVERY_INTERVAL)
        {
            return;
        }
        self.last_hook_attempt = Some(now);
        // Registration is idempotent in the bridge.  These names are the
        // exact v3.0.1-safe hooks used by the former C++ implementation.
        let mut finish_ready = self.finish_hook_ready;
        for (class, function) in [
            ("PC_MainMenu_C", "InpActEvt_pause_K2Node_InputActionEvent_1"),
            ("GameModeSinglePlayer_C", "LevelReset"),
            ("GameModeSinglePlayer_C", "playerMapFinish"),
            ("leaderboardManager_C", "submitMapFinishTime"),
            ("piston_C", "calculateNewAlpha"),
            ("rotor_C", "calculateNewAlpha"),
            ("beamTrap_C", "updateLocation"),
            ("spinDecor_C", "ReceiveTick"),
        ] {
            let installed = hook(class, function);
            if class == "GameModeSinglePlayer_C" && function == "playerMapFinish" {
                finish_ready |= installed;
            }
        }
        self.finish_hook_ready = finish_ready;
    }

    fn publish_event_policy(&self, allow_native_loading_reset: bool) {
        let mut flags = 0u32;
        if self.managed_match {
            flags |= 1;
        }
        if self.practice_tainted {
            flags |= 2;
        }
        if self.managed_match && self.start_allowed {
            flags |= 4;
        }
        if allow_native_loading_reset {
            flags |= 8;
        }
        set_event_policy(flags);
    }

    fn native_loading_reset_allowed(&self, now: Instant) -> bool {
        self.managed_match
            && self.session_active
            && native_load_binding_matches(
                &self.session_map_id,
                &ApprovedMap {
                    id: self.approved_map_id.clone(),
                    native_id: self.approved_native_id.clone(),
                    content_hash: self.approved_content_hash.clone(),
                    content_verified: self.approved_content_verified,
                    ..ApprovedMap::default()
                },
                &self.requested_travel,
                &self
                    .game_instance
                    .get_string("currentlLevelID.levelName_16_56B9FAFA4240C9D92AB904AE3B064569")
                    .unwrap_or_default(),
            )
            && self
                .native_load_deadline
                .is_some_and(|deadline| now < deadline)
            && self.native_load_epoch == self.epoch
            && self.game_instance.valid()
            && self.game_instance.get_bool("isLoadingLevel") == Some(true)
    }

    fn cached_scalar_speed(&mut self, actor: Object) -> Option<f64> {
        if let Some(speed) = self.scalar_speeds.get(&actor) {
            return *speed;
        }
        // Weak handle generations prevent reuse across actors; bound the
        // optional per-world cache even on maps with many dynamic actors.
        if self.scalar_speeds.len() >= 256 {
            self.scalar_speeds.clear();
        }
        let speed = Self::scalar_speed(actor);
        self.scalar_speeds.insert(actor, speed);
        speed
    }

    fn scalar_speed(actor: Object) -> Option<f64> {
        // UE4SS v3.0.1 has no reflected map iterator.  ExportText is the
        // engine-owned representation used in the old safe implementation.
        let source = actor.export_text("instanceScalarEditableVariables")?;
        let start = source.find("speed")?;
        let rest = &source[start..source.len().min(start + 128)];
        let field = rest.find("value_2_B8A637DE46D897A76BABA5B91F0706A9=")?;
        let number: String = rest[field + "value_2_B8A637DE46D897A76BABA5B91F0706A9=".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
            .collect();
        let speed = number.parse::<f64>().ok()?;
        (speed.is_finite() && (0.0..=1000.0).contains(&speed) && speed > 0.0).then_some(speed)
    }

    fn sync_level_motion(&mut self, object: Object, name: &str, seconds: f64) -> Option<bool> {
        use super::{piston_phase, rotor_phase};
        if !self.synchronized
            || !seconds.is_finite()
            || seconds < 0.0
            || !object.valid()
            || object.world() != self.world
            || self
                .shared_level_sample
                .is_none_or(|sample| sample.elapsed() > Duration::from_millis(1500))
        {
            return None;
        }
        let class = object.class_name();
        match (class.as_str(), name) {
            ("beamTrap_C", "updateLocation") => {
                let speed = f64::from(object.get_float("trapSpeed")?);
                let width = f64::from(object.get_float("movementWidth")?);
                let offset = f64::from(object.get_float("movementOffset")?);
                if speed <= 0.0 || width <= 0.0 {
                    return None;
                }
                let alpha = piston_phase(seconds, speed * 2.0 / width * 1110.0, offset) as f32;
                if !alpha.is_finite() {
                    return None;
                }
                object
                    .set("movementAlpha", Value::F32(alpha))
                    .then_some(false)
            }
            ("piston_C", "calculateNewAlpha") => {
                let alpha = piston_phase(
                    seconds,
                    self.cached_scalar_speed(object)?,
                    f64::from(object.get_float("offset")?),
                ) as f32;
                object
                    .set("movementAlpha", Value::F32(alpha))
                    .then_some(true)
            }
            ("rotor_C", "calculateNewAlpha") => {
                let alpha = rotor_phase(
                    seconds,
                    self.cached_scalar_speed(object)?,
                    f64::from(object.get_float("offset")?),
                ) as f32;
                object
                    .set("movementAlpha", Value::F32(alpha))
                    .then_some(true)
            }
            ("spinDecor_C", "ReceiveTick") => {
                let mut rotation = object.get_vec3("baseRot")?;
                rotation[2] += (seconds % 20.0 * 20.0) as f32;
                object
                    .invoke(
                        "K2_SetActorRotation",
                        &[
                            Arg::rot3("NewRotation", rotation),
                            Arg::bool("bTeleportPhysics", false),
                        ],
                    )
                    .then_some(true)
            }
            _ => None,
        }
    }

    fn update_ghosts<N: NetworkPort>(
        &mut self,
        net: &mut N,
        now: Instant,
        bump_ready: bool,
        visual_delta: f32,
    ) {
        self.resolve_ghost_class();
        self.resolve_ghost_manager();
        if self
            .last_appearance_capture
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1))
        {
            self.last_appearance_capture = Some(now);
            let appearance = capture_appearance(self.ghost_manager);
            if !appearance.is_empty() {
                net.set_appearance(appearance);
            }
        }
        let origin = self.world_origin();
        let motion_time = now.duration_since(self.motion_origin).as_secs_f64();
        let refresh_lifetime = self
            .last_lifetime_refresh
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1));
        if refresh_lifetime {
            self.last_lifetime_refresh = Some(now);
        }
        let local_wheels = capture_wheels(self.local_car);
        let local_velocities = local_wheels
            .as_ref()
            .and_then(|wheels| wheel_velocities(self.local_car, wheels));
        let mut wheel_delta = [0.0f32; 3];
        for (&id, state) in &mut self.remotes {
            let pose = state.motion.sample(motion_time);
            let local = [
                (pose.position[0] - f64::from(origin[0])) as f32,
                (pose.position[1] - f64::from(origin[1])) as f32,
                (pose.position[2] - f64::from(origin[2])) as f32,
            ];
            let rotation = [
                pose.rotation[0] as f32,
                pose.rotation[1] as f32,
                pose.rotation[2] as f32,
            ];
            let actor = self.actors.entry(id).or_insert_with(|| RemoteActor {
                object: Object::default(),
                collision_enabled: false,
                collision_configured: false,
                next_collision_attempt: now,
            });
            if !actor.object.valid()
                && now >= state.next_spawn_attempt
                && self.ghost_class.valid()
                && self.world.valid()
            {
                state.next_spawn_attempt = now + Duration::from_secs(1);
                let candidate = spawn(self.ghost_class, self.world, local, rotation);
                if candidate.valid() {
                    let _ =
                        candidate.invoke("SetActorHiddenInGame", &[Arg::bool("bNewHidden", false)]);
                    let _ = candidate.invoke(
                        "SetActorEnableCollision",
                        &[Arg::bool("bNewActorEnableCollision", false)],
                    );
                    let _ =
                        candidate.invoke("SetActorTickEnabled", &[Arg::bool("bEnabled", false)]);
                    let _ = candidate
                        .invoke("SetLifeSpan", &[Arg::float("InLifespan", GHOST_LIFETIME)]);
                    actor.object = candidate;
                }
            }
            if !actor.object.valid() {
                continue;
            }
            if refresh_lifetime {
                let _ = actor
                    .object
                    .invoke("SetLifeSpan", &[Arg::float("InLifespan", GHOST_LIFETIME)]);
            }
            if !actor.collision_configured && now >= actor.next_collision_attempt {
                actor.next_collision_attempt = now + Duration::from_secs(1);
                actor.collision_configured =
                    configure_remote_collision(actor.object, self.local_car);
            }
            let local_position = self
                .local_car
                .call("K2_GetActorLocation", &[], "ReturnValue")
                .and_then(|value| value.vec3())
                .unwrap_or([f32::NAN; 3]);
            let local_absolute = [
                f64::from(local_position[0]) + f64::from(origin[0]),
                f64::from(local_position[1]) + f64::from(origin[1]),
                f64::from(local_position[2]) + f64::from(origin[2]),
            ];
            let remote_absolute = pose.position;
            let contact_enabled = state.contact.update(
                remote_absolute,
                local_absolute,
                motion_time,
                bump_ready
                    && actor.collision_configured
                    && state.packet.animation.flags & 17 == 17
                    && pose.animation.flags & 17 == 17
                    && now.duration_since(state.last_received) <= Duration::from_millis(200),
            );
            if !contact_enabled && actor.collision_enabled {
                let _ = set_remote_collision_enabled(actor.object, false);
                actor.collision_enabled = false;
            }
            let enable_after_move = contact_enabled && !actor.collision_enabled;
            let _ = actor.object.invoke(
                "K2_SetActorLocationAndRotation",
                &[
                    Arg::vec3("NewLocation", local),
                    Arg::rot3("NewRotation", rotation),
                    Arg::bool("bSweep", false),
                    Arg::bool("bTeleport", !actor.collision_enabled),
                ],
            );
            if enable_after_move {
                actor.collision_enabled = self.local_collision.enable_local(self.local_car)
                    && set_remote_collision_enabled(actor.object, true);
                if !actor.collision_enabled {
                    state.contact.reset();
                }
            }
            apply_animation(actor.object, pose.animation, visual_delta);
            if actor.collision_enabled {
                if let (Some(local_wheels), Some(velocities), Some(remote_wheels)) =
                    (local_wheels, local_velocities, capture_wheels(actor.object))
                {
                    let contact = state.wheel_contact.update_with_velocities(
                        local_wheels,
                        remote_wheels,
                        velocities,
                        motion_time,
                        true,
                    );
                    if contact.valid_contact {
                        for (sum, value) in wheel_delta.iter_mut().zip(contact.delta_velocity) {
                            *sum += value;
                        }
                    }
                } else {
                    state.wheel_contact.reset();
                }
            } else {
                state.wheel_contact.reset();
            }
            if now >= state.next_identity_refresh {
                state.display_name = net.player_name(id);
                state.next_identity_refresh = now + DISCOVERY_INTERVAL;
                if !state.display_name.is_empty() {
                    let _ = actor.object.set(
                        "PlayerDisplayName",
                        Value::String(state.display_name.clone()),
                    );
                    let component = actor.object.get_object("Widget");
                    let widget = component
                        .call("GetWidget", &[], "ReturnValue")
                        .and_then(|value| value.object())
                        .unwrap_or_default();
                    let text = widget.get_object("displayText");
                    if text.valid() {
                        let _ = text.invoke(
                            "SetText",
                            &[Arg::text("InText", state.display_name.clone())],
                        );
                        let _ = text.set("Font.Size", Value::I32(20));
                        let _ =
                            text.invoke("SetFont", &[Arg::property("InFontInfo", text, "Font")]);
                        let _ = text.set("ColorAndOpacity.SpecifiedColor", Value::Color4([1.0; 4]));
                        let _ = text.set("ColorAndOpacity.ColorUseRule", Value::I32(0));
                        let _ = text.invoke(
                            "SetColorAndOpacity",
                            &[Arg::property("InColorAndOpacity", text, "ColorAndOpacity")],
                        );
                        let _ = text.invoke("SetJustification", &[Arg::int("InJustification", 1)]);
                    }
                    let _ = widget
                        .get_object("iconScaleBox")
                        .invoke("SetVisibility", &[Arg::int("InVisibility", 1)]);
                    let _ = widget
                        .get_object("topIcon")
                        .invoke("SetVisibility", &[Arg::int("InVisibility", 1)]);
                    let _ = widget.invoke("SetRenderOpacity", &[Arg::float("InOpacity", 1.0)]);
                    let _ = component.invoke(
                        "SetTintColorAndOpacity",
                        &[Arg::color("NewTintColorAndOpacity", [1.0; 4])],
                    );
                    let _ = component.invoke(
                        "SetVisibility",
                        &[
                            Arg::bool("NewVisibility", true),
                            Arg::bool("bPropagateToChildren", true),
                        ],
                    );
                }
            }
            if now >= state.next_cosmetic_refresh {
                state.appearance = net.player_appearance(id);
                state.next_cosmetic_refresh = now + DISCOVERY_INTERVAL;
                if state.appearance != state.attempted_appearance {
                    state.appearance_attempts = 0;
                    state.appearance_applied = false;
                }
            }
            if !state.appearance.is_empty()
                && (!state.appearance_applied && state.appearance_attempts < 3)
                && now >= state.next_appearance_attempt
            {
                state.next_appearance_attempt = now + Duration::from_secs(1);
                state.appearance_attempts += 1;
                state.attempted_appearance = state.appearance.clone();
                let _ = set_remote_collision_enabled(actor.object, false);
                actor.collision_enabled = false;
                actor.collision_configured = false;
                state.contact.reset();
                state.appearance_applied =
                    apply_appearance(actor.object, self.ghost_manager, &state.appearance);
            }
        }
        if !self.actors.values().any(|actor| actor.collision_enabled) {
            self.local_collision.restore_local();
        }
        let magnitude = wheel_delta
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        if magnitude.is_finite() && magnitude > 0.001 && self.bump_allowance > 0.0 {
            let amount = magnitude.min(self.bump_allowance);
            let impulse = wheel_delta.map(|value| value * amount / magnitude);
            if apply_bump(self.local_car, impulse) {
                self.bump_allowance -= amount;
            }
        }
    }

    fn update_remote_hud(&mut self) {
        let visible: Vec<_> = self
            .remotes
            .iter()
            .map(|(&id, state)| {
                (
                    id,
                    state
                        .motion
                        .sample(
                            Instant::now()
                                .duration_since(self.motion_origin)
                                .as_secs_f64(),
                        )
                        .progress,
                    state.display_name.clone(),
                )
            })
            .collect();
        for (id, progress, name) in visible {
            self.hud.update(self.world, id, progress, &name);
        }
    }

    fn verify_anchor<N: NetworkPort>(&mut self, net: &mut N) {
        if self.native_start_anchor_verified {
            return;
        }
        let now = Instant::now();
        if self
            .next_anchor_check
            .is_some_and(|deadline| now < deadline)
        {
            return;
        }
        self.next_anchor_check = Some(now + DISCOVERY_INTERVAL);
        let map = net.approved_map();
        let Some(expected) = map.expected_start else {
            return;
        };
        if !map.content_verified || !map.expected_start_present {
            return;
        }
        let start = find_first("startLine_C");
        if !start.valid() || start.world() != self.world {
            return;
        }
        let Some(values) = start.call_multi(
            "calculateSpawnLocation",
            &[],
            &["spawnLocation", "spawnRotation"],
        ) else {
            return;
        };
        let [position, rotation] = values.as_slice() else {
            return;
        };
        let Some(position) = position.vec3() else {
            return;
        };
        let Some(rotation) = rotation.vec3() else {
            return;
        };
        let origin = self.world_origin();
        let anchor = Anchor {
            position: Vec3 {
                x: position[0] + origin[0] as f32,
                y: position[1] + origin[1] as f32,
                z: position[2] + origin[2] as f32,
            },
            rotation: Vec3 {
                x: rotation[0],
                y: rotation[1],
                z: rotation[2],
            },
        };
        if anchor.matches(&expected) {
            self.native_start_anchor_verified = true;
            net.set_native_start_anchor_verified(true);
        }
    }

    fn apply_spawn<N: NetworkPort>(&mut self, net: &mut N) {
        if let Some(grant) = net.take_spawn_grant() {
            self.pending_spawn = Some(SpawnGrant {
                map_epoch: grant.map_epoch,
                round_id: grant.round_id,
                spawn_generation: grant.spawn_generation,
                origin: [grant.origin_x, grant.origin_y, grant.origin_z],
                pose: Pose {
                    position: Vec3 {
                        x: grant.pos_x,
                        y: grant.pos_y,
                        z: grant.pos_z,
                    },
                    rotation: Vec3 {
                        x: grant.pitch,
                        y: grant.yaw,
                        z: grant.roll,
                    },
                    progress: -1.0,
                },
            });
        }
        let Some(grant) = self.pending_spawn else {
            return;
        };
        if !grant_is_current(
            grant,
            self.epoch,
            net.round_id(),
            net.spawn_generation(),
            true,
        ) {
            self.pending_spawn = None;
            return;
        }
        if !self.native_start_anchor_verified {
            return;
        }
        if self.reset_spawn != Some((grant.round_id, grant.spawn_generation)) {
            // This is the sole server-authorized native reset. Publish the
            // exemption before ProcessEvent so the re-entrant C++ hook lets
            // it through instead of turning it into a player death/retry.
            self.allow_managed_reset = true;
            self.discard_local_correction = true;
            self.publish_event_policy(true);
            let reset = self.game_mode.invoke("LevelReset", &[]);
            self.allow_managed_reset = false;
            self.publish_event_policy(false);
            if !reset {
                return;
            }
            self.reset_spawn = Some((grant.round_id, grant.spawn_generation));
            self.on_local_restart();
            return;
        }
        let origin = self.world_origin();
        let position = [
            (f64::from(grant.origin[0]) + f64::from(grant.pose.position.x) - f64::from(origin[0]))
                as f32,
            (f64::from(grant.origin[1]) + f64::from(grant.pose.position.y) - f64::from(origin[1]))
                as f32,
            (f64::from(grant.origin[2]) + f64::from(grant.pose.position.z) - f64::from(origin[2]))
                as f32,
        ];
        let moved = self
            .local_car
            .call(
                "K2_SetActorLocationAndRotation",
                &[
                    Arg::vec3("NewLocation", position),
                    Arg::rot3(
                        "NewRotation",
                        [
                            grant.pose.rotation.x,
                            grant.pose.rotation.y,
                            grant.pose.rotation.z,
                        ],
                    ),
                    Arg::bool("bSweep", false),
                    Arg::bool("bTeleport", true),
                ],
                "ReturnValue",
            )
            .and_then(|value| value.boolean())
            .unwrap_or(false);
        if !moved {
            return;
        }
        let root = self.local_car.get_object("RootComponent");
        let _ = root.invoke(
            "SetAllPhysicsLinearVelocity",
            &[
                Arg::vec3("NewVel", [0.0; 3]),
                Arg::bool("bAddToCurrent", false),
            ],
        );
        let _ = root.invoke(
            "SetAllPhysicsAngularVelocityInDegrees",
            &[
                Arg::vec3("NewAngVel", [0.0; 3]),
                Arg::bool("bAddToCurrent", false),
            ],
        );
        self.authorized_spawn = Some((grant.round_id, grant.spawn_generation));
        self.discard_local_correction = true;
        self.emergency_disable_contacts();
        self.local_collision.restore_local();
        self.bump_needs_rearm = true;
        self.bump_allowance = 300.0;
        self.pending_spawn = None;
    }

    fn update_managed_input<N: NetworkPort>(&mut self, net: &N) {
        if self.managed_input_held
            && (self.managed_input_car != self.local_car
                || self.managed_input_controller != self.controller)
        {
            // Release the captured target before replacing it after a respawn.
            if self.managed_input_car.valid()
                && self.managed_input_controller.valid()
                && !self.managed_input_car.invoke(
                    "EnableInput",
                    &[Arg::object(
                        "PlayerController",
                        self.managed_input_controller,
                    )],
                )
            {
                return;
            }
            self.managed_input_held = false;
            self.managed_input_car = Object::default();
            self.managed_input_controller = Object::default();
        }
        if !self.local_car.valid() || !self.controller.valid() {
            return;
        }
        let may_drive = net.start_allowed()
            && self.authorized_spawn == Some((net.round_id(), net.spawn_generation()));
        if let Some(function) = input_action(self.managed_input_held, may_drive) {
            if !self.local_car.invoke(
                function,
                &[Arg::object("PlayerController", self.controller)],
            ) {
                return;
            }
            self.managed_input_held = !may_drive;
            if self.managed_input_held {
                self.managed_input_car = self.local_car;
                self.managed_input_controller = self.controller;
            } else {
                self.managed_input_car = Object::default();
                self.managed_input_controller = Object::default();
            }
        }
    }

    fn world_origin(&self) -> [i32; 3] {
        find("/Script/Engine.Default__GameplayStatics")
            .call(
                "GetWorldOriginLocation",
                &[Arg::object("WorldContextObject", self.world)],
                "ReturnValue",
            )
            .and_then(|value| value.int_vec3())
            .unwrap_or([0; 3])
    }

    fn locally_paused(&self) -> bool {
        find("/Script/Engine.Default__GameplayStatics")
            .call(
                "IsGamePaused",
                &[Arg::object("WorldContextObject", self.world)],
                "ReturnValue",
            )
            .and_then(|value| value.boolean())
            .unwrap_or(false)
    }

    fn approved_level_source(&self, map: &ApprovedMap) -> Option<String> {
        if map.custom_content {
            return None;
        }
        (0..self.game_instance.array_len("gameLevels")).find_map(|index| {
            let path = format!("gameLevels[{index}]");
            (self
                .game_instance
                .get_string(&format!(
                    "{path}.levelName_16_56B9FAFA4240C9D92AB904AE3B064569"
                ))
                .as_deref()
                == Some(map.native_id.as_str()))
            .then_some(path)
        })
    }

    /// Uses the exact native browser loader.  The bridge performs all struct
    /// copies by reflected property identity; Rust only selects a catalog
    /// entry whose native level-name matches the approved server map.
    fn request_managed_travel<N: NetworkPort>(&mut self, net: &mut N, now: Instant) -> bool {
        let map = net.approved_map();
        if !net.managed_match()
            || !net.has_session()
            || !self.world.valid()
            || !self.game_instance.valid()
            || !map.content_verified
            || map.native_id.is_empty()
            || map.native_path.is_empty()
            || map.id != net.session_map()
        {
            return false;
        }
        if self.game_instance.get_bool("isLoadingLevel") == Some(true) {
            return true;
        }
        if self
            .next_managed_travel_attempt
            .is_some_and(|retry| now < retry)
        {
            return false;
        }
        let target = format!("{}:{}", map.native_id, map.content_hash);
        if self.requested_travel == target
            && self
                .native_load_deadline
                .is_some_and(|deadline| now < deadline)
        {
            return true;
        }
        let class = find("/Game/mapSaveAndLoad/mapSaverAndLoader.mapSaverAndLoader_C");
        if !class.valid() {
            return false;
        }
        let loader = spawn(class, self.world, [0.0; 3], [0.0; 3]);
        if !loader.valid() {
            return false;
        }
        let mut args = vec![Arg::string("levelName", map.native_id.clone())];
        let source = self.approved_level_source(&map);
        if let Some(source) = source.as_deref() {
            args.push(Arg::property("levelId", self.game_instance, source));
        } else if map.custom_content {
            // The bridge must initialize this parameter struct and resolve
            // these dotted reflected fields before ProcessEvent.
            args.push(Arg::string(
                "levelId.levelName_16_56B9FAFA4240C9D92AB904AE3B064569",
                map.native_id.clone(),
            ));
            args.push(Arg::string(
                "levelId.levelDisplayName_19_23FB8975430762D7D162FE813CE1F78E",
                map.id.clone(),
            ));
        } else {
            let _ = loader.invoke("K2_DestroyActor", &[]);
            return false;
        }
        self.native_start_anchor_verified = false;
        net.set_native_start_anchor_verified(false);
        self.requested_travel = target;
        self.native_load_deadline = Some(now + Duration::from_secs(15));
        self.native_load_epoch = self.epoch;
        self.native_load_timed_out = false;
        self.next_managed_travel_attempt = Some(now + Duration::from_secs(3));
        self.gameplay_ready = false;
        self.publish_event_policy(true);
        let called = loader.invoke("loadLevelFromIndexOrName", &args);
        self.publish_event_policy(false);
        if loader.valid() {
            let _ = loader.invoke("K2_DestroyActor", &[]);
        }
        if !called {
            self.clear_failed_travel();
            return false;
        }
        let _ = self
            .game_instance
            .invoke("switchGameMode", &[Arg::int("gameMode", 3)]);
        if let Some(source) = source {
            let _ = self.game_instance.set(
                "currentlLevelID",
                Value::Property {
                    owner: self.game_instance,
                    path: source,
                },
            );
        } else {
            let _ = self.game_instance.set(
                "currentlLevelID.levelName_16_56B9FAFA4240C9D92AB904AE3B064569",
                Value::String(map.native_id),
            );
            let _ = self.game_instance.set(
                "currentlLevelID.levelDisplayName_19_23FB8975430762D7D162FE813CE1F78E",
                Value::String(map.id),
            );
        }
        true
    }

    /// A reflected loader failure did not start native travel. Keep none of
    /// its identity around: later map matching must not treat it as approved.
    fn clear_failed_travel(&mut self) {
        self.native_load_deadline = None;
        self.native_load_epoch = 0;
        self.native_load_timed_out = false;
        self.requested_travel.clear();
    }

    /// Applies the native-reset cleanup after the bridge has admitted a
    /// GameModeSinglePlayer LevelReset. The typed runtime queue calls this
    /// even when the original UObject handle has become stale.
    pub fn on_local_restart(&mut self) {
        self.practice_tainted = false;
        self.discard_local_correction = true;
        self.publish_event_policy(self.native_loading_reset_allowed(Instant::now()));
        if self.deleter_enable_pending {
            if let Some(ambience) = self.deleter_original.take()
                && self.deleter_controller.valid()
            {
                let _ = self
                    .deleter_controller
                    .set("ambienceMode", Value::Bool(ambience));
            }
            self.deleter_enable_pending = false;
            self.deleter_controller = Object::default();
        }
        self.emergency_disable_contacts();
        self.local_collision.restore_local();
        self.bump_needs_rearm = true;
        self.bump_allowance = 300.0;
    }

    /// Called directly from the C++ ProcessEvent hook.  It performs no network
    /// I/O: actions are drained by `update` on the following game tick.
    pub fn on_event(&mut self, object: Object, name: &str) -> bool {
        if let Some(suppress) = self.sync_level_motion(object, name, self.level_seconds()) {
            self.practice_tainted = true;
            self.publish_event_policy(false);
            return suppress;
        }
        let class = object.class_name();
        if name.eq_ignore_ascii_case("InpActEvt_pause_K2Node_InputActionEvent_1")
            && class.eq_ignore_ascii_case("PC_MainMenu_C")
            && self.managed_match
            && self.start_allowed
        {
            self.race_menu_requested = true;
            return true;
        }
        if name.eq_ignore_ascii_case("LevelReset")
            && class.eq_ignore_ascii_case("GameModeSinglePlayer_C")
        {
            if self.managed_match
                && !self.allow_managed_reset
                && !self.native_loading_reset_allowed(Instant::now())
            {
                self.pending_retry_or_death = true;
                return true;
            }
            self.on_local_restart();
            return false;
        }
        if name.eq_ignore_ascii_case("playerMapFinish")
            && class.eq_ignore_ascii_case("GameModeSinglePlayer_C")
            && self.managed_match
        {
            self.pending_finish = true;
            return true;
        }
        if name.eq_ignore_ascii_case("submitMapFinishTime")
            && class.eq_ignore_ascii_case("leaderboardManager_C")
            && self.practice_tainted
        {
            log("[RunwayMP] Blocked practice leaderboard submission.");
            return true;
        }
        false
    }

    fn level_seconds(&self) -> f64 {
        self.shared_level_seconds
    }

    pub fn update(&mut self, net: &mut crate::network::NetworkManager) {
        if self.in_update {
            return;
        }
        self.in_update = true;
        let result = self.update_inner(net);
        self.in_update = false;
        if result.is_err() {
            self.emergency_disable_contacts();
            self.status("Gameplay update failed safely");
        }
    }

    fn update_inner(&mut self, net: &mut crate::network::NetworkManager) -> Result<(), ()> {
        let now = Instant::now();
        self.install_native_hooks(now);
        let (packets, left) = net.poll_game_packets();
        for id in left {
            self.remove_remote(id);
        }
        for packet in packets {
            self.accept_packet(packet, now);
        }
        self.managed_match = net.managed_match();
        self.start_allowed = net.start_allowed();
        self.one_life_match = net.one_life_match();
        self.shared_level_seconds = net.level_time_seconds();
        self.shared_level_sample = Some(now);
        let approved = net.approved_map();
        self.session_active = net.has_session() && !net.session_map().is_empty();
        self.session_map_id = net.session_map().to_owned();
        self.approved_map_id = approved.id.clone();
        self.approved_native_id = approved.native_id.clone();
        self.approved_content_hash = approved.content_hash.clone();
        self.approved_content_verified = approved.content_verified;
        self.publish_event_policy(self.native_loading_reset_allowed(now));
        if std::mem::take(&mut self.pending_retry_or_death) {
            if self.one_life_match {
                net.report_death();
            } else {
                net.request_retry();
            }
        }
        if std::mem::take(&mut self.pending_finish) {
            net.report_finish();
        }
        // Always drain authoritative queues before any loading/disconnect early
        // return. A pre-transition correction or impulse must never fire later.
        let queued_correction = net.take_local_correction();
        let incoming_bumps = net.take_car_bumps();
        self.expire_stale(now);
        if !net.connected() {
            if self.was_connected {
                self.reset_world_state(net, true);
            }
            self.was_connected = false;
            self.was_host = false;
            self.host_map_choice_allowed = false;
            self.last_announced_map.clear();
            self.native_load_deadline = None;
            self.native_load_timed_out = false;
            self.requested_travel.clear();
            self.next_managed_travel_attempt = None;
            self.native_load_epoch = 0;
            self.epoch = 0;
            self.status("Disconnected");
            return Ok(());
        }
        self.was_connected = true;
        let became_host = net.host() && !self.was_host;
        if became_host {
            self.last_announced_map.clear();
            self.host_map_choice_allowed = net.session_map().is_empty();
        }
        self.was_host = net.host();
        if !self.discover(net, now) {
            self.status("Waiting for player controller");
            return Ok(());
        }
        let loading_map = net.approved_map();
        let loading_target = format!("{}:{}", loading_map.native_id, loading_map.content_hash);
        if !net.managed_match()
            || self.epoch != net.session_epoch()
            || !loading_map.content_verified
            || loading_map.id != net.session_map()
            || self.requested_travel != loading_target
        {
            self.native_load_deadline = None;
            self.native_load_timed_out = false;
        }
        if self
            .native_load_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.native_load_timed_out = true;
            self.synchronized = false;
            self.gameplay_ready = false;
            net.set_native_start_anchor_verified(false);
            self.status("Native map loading timed out. Leave the room and return to the main menu before retrying.");
            return Ok(());
        }
        if self.native_load_timed_out {
            self.status("Native map loading timed out. Leave the room and return to the main menu before retrying.");
            return Ok(());
        }
        let level = self
            .game_instance
            .get_string("currentlLevelID.levelName_16_56B9FAFA4240C9D92AB904AE3B064569")
            .unwrap_or_default();
        // The game instance keeps its old level ID in the main menu. Only
        // the current world's game mode may authorize a host announcement.
        if self.game_mode.class_name() == "GM_MainMenu_C" {
            if !net.managed_match() && net.host() && !self.last_announced_map.is_empty() {
                net.select_map("");
            }
            self.last_announced_map.clear();
            self.host_map_choice_allowed = !net.managed_match() && net.host();
            self.reset_world_state(net, false);
            self.active_level = level;
            self.epoch = net.session_epoch();
            if net.managed_match() && self.request_managed_travel(net, now) {
                self.status("Loading server-selected level");
            } else {
                self.status("Waiting for level");
            }
            return Ok(());
        }
        if level.is_empty() {
            if !net.managed_match() && net.host() && !self.last_announced_map.is_empty() {
                net.select_map("");
                self.last_announced_map.clear();
            }
            self.reset_world_state(net, false);
            self.active_level.clear();
            self.status("Waiting for level");
            return Ok(());
        }
        if level != self.active_level {
            self.reset_world_state(net, false);
            self.active_level = level;
            if !net.managed_match() && net.host() && !became_host {
                self.host_map_choice_allowed = true;
            }
            self.status("Loading level");
            return Ok(());
        }
        if !self.game_mode.valid() || self.game_mode.class_name() != "GameModeSinglePlayer_C" {
            self.reset_world_state(net, false);
            self.epoch = net.session_epoch();
            if net.managed_match() && self.request_managed_travel(net, now) {
                self.status("Loading server-selected level");
                return Ok(());
            }
            self.status("Waiting for gameplay");
            return Ok(());
        }
        // The host chooses the initial map before there is a session map,
        // and can announce a deliberate native map change before it matches.
        if !net.managed_match()
            && net.host()
            && self.active_level != self.last_announced_map
            && (self.host_map_choice_allowed
                || net.session_map().is_empty()
                || self.active_level == net.session_map())
        {
            net.select_map(&self.active_level);
            self.last_announced_map = self.active_level.clone();
            self.host_map_choice_allowed = false;
        }
        if !net.has_session() || net.session_map().is_empty() {
            self.reset_world_state(net, true);
            self.status("Server has no active map");
            return Ok(());
        }
        if self.epoch != net.session_epoch() {
            self.reset_world_state(net, true);
            self.epoch = net.session_epoch();
        }
        let map = net.approved_map();
        if net.managed_match()
            && (!map.content_verified
                || map.id != net.session_map()
                || map.native_id != self.active_level
                || self.requested_travel != format!("{}:{}", map.native_id, map.content_hash))
        {
            self.reset_world_state(net, true);
            if self.request_managed_travel(net, now) {
                self.status("Loading server-selected level");
            } else {
                self.status("Server requires verified native travel");
            }
            return Ok(());
        }
        if net.managed_match() && self.game_instance.get_bool("isLoadingLevel") != Some(false) {
            self.status("Waiting for native level loading");
            return Ok(());
        }
        if net.managed_match()
            && self.native_load_epoch == self.epoch
            && self.requested_travel == format!("{}:{}", map.native_id, map.content_hash)
        {
            self.native_load_deadline = None;
            self.native_load_timed_out = false;
        }
        if !net.managed_match() && self.active_level != net.session_map() {
            self.reset_world_state(net, true);
            self.status("Server map differs; select it in the native menu");
            return Ok(());
        }
        self.synchronized = true;
        self.gameplay_ready = local_car_ready_for_gameplay(
            self.local_car.valid(),
            self.local_car.world() == self.world,
        );
        if !self.gameplay_ready {
            self.status("Waiting for local car");
            return Ok(());
        }
        self.update_server_rules(net);
        if net.managed_match() {
            self.verify_anchor(net);
            net.set_native_finish_hook_supported(self.finish_hook_ready);
            let _ = net.report_native_ready();
            self.practice_tainted = true;
            self.apply_spawn(net);
            self.update_managed_input(net);
        }
        let correction = queued_correction;
        if self.discard_local_correction {
            self.discard_local_correction = false;
        } else if let Some(correction) = correction.filter(|p| p.map_epoch == self.epoch) {
            self.emergency_disable_contacts();
            self.bump_needs_rearm = true;
            self.bump_allowance = 300.0;
            let origin = self.world_origin();
            let _ = self.local_car.invoke(
                "K2_SetActorLocationAndRotation",
                &[
                    Arg::vec3(
                        "NewLocation",
                        [
                            (f64::from(correction.origin_x) + f64::from(correction.pos_x)
                                - f64::from(origin[0])) as f32,
                            (f64::from(correction.origin_y) + f64::from(correction.pos_y)
                                - f64::from(origin[1])) as f32,
                            (f64::from(correction.origin_z) + f64::from(correction.pos_z)
                                - f64::from(origin[2])) as f32,
                        ],
                    ),
                    Arg::rot3(
                        "NewRotation",
                        [correction.pitch, correction.yaw, correction.roll],
                    ),
                    Arg::bool("bSweep", false),
                    Arg::bool("bTeleport", true),
                ],
            );
        }
        let bump_active =
            net.rules().car_bumps_enabled && !self.locally_paused() && can_bump(self.local_car);
        if !bump_active {
            self.bump_needs_rearm = true;
        }
        if self.bump_needs_rearm {
            self.bump_ready_after = now + Duration::from_millis(750);
            if bump_active {
                self.bump_needs_rearm = false;
            }
        }
        let bump_ready = bump_active && now >= self.bump_ready_after;
        if !bump_ready {
            self.local_collision.restore_local();
        }
        let visual_delta = self
            .last_visual_update
            .map(|last| now.duration_since(last).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.016);
        self.last_visual_update = Some(now);
        self.bump_allowance = (self.bump_allowance + visual_delta * 1200.0).min(300.0);
        let mut combined_bump = [0.0f32; 3];
        for bump in incoming_bumps {
            if bump.map_epoch == self.epoch && bump_ready {
                for (total, value) in combined_bump.iter_mut().zip(bump.delta_velocity) {
                    *total += value;
                }
            }
        }
        let magnitude = combined_bump
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        if magnitude.is_finite() && magnitude > 0.001 && self.bump_allowance > 0.0 {
            let applied = magnitude.min(self.bump_allowance);
            let impulse = combined_bump.map(|value| value * applied / magnitude);
            if apply_bump(self.local_car, impulse) {
                self.bump_allowance -= applied;
                self.practice_tainted = true;
            }
        }
        self.update_ghosts(net, now, bump_ready, visual_delta);
        self.update_remote_hud();
        if self
            .last_send
            .is_none_or(|last| now.duration_since(last) >= SEND_INTERVAL)
            && self.local_car.valid()
            && (!net.managed_match()
                || self.authorized_spawn == Some((net.round_id(), net.spawn_generation()))
                    && net.start_allowed())
        {
            let position = self
                .local_car
                .call("K2_GetActorLocation", &[], "ReturnValue")
                .and_then(|v| v.vec3())
                .unwrap_or([0.0; 3]);
            let rotation = self
                .local_car
                .call("K2_GetActorRotation", &[], "ReturnValue")
                .and_then(|v| v.vec3())
                .unwrap_or([0.0; 3]);
            let progress = self.hud.local_progress(self.world).unwrap_or(-1.0);
            NetworkPort::send_local_transform(
                net,
                self.epoch,
                self.world_origin(),
                Pose {
                    position: Vec3 {
                        x: position[0],
                        y: position[1],
                        z: position[2],
                    },
                    rotation: Vec3 {
                        x: rotation[0],
                        y: rotation[1],
                        z: rotation[2],
                    },
                    progress,
                },
                progress,
                {
                    let mut animation = capture_animation(self.local_car);
                    if !bump_ready {
                        animation.flags &= !16;
                    }
                    animation
                },
            );
            self.last_send = Some(now);
        }
        self.status(if self.ghost_class.valid() {
            "Sharing driving state"
        } else {
            "Loading remote car"
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/game/entity_manager.rs"]
mod tests;
