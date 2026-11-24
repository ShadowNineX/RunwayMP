use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::remote_effects::DriftTrail;
use crate::protocol::{
    CameraPose, CarBumpPacket, PlayerPacket, SpawnGrantPacket, VehicleAnimation,
};
use crate::unreal::{
    Arg, Object, Value, find, find_first, guard_script, hook, load_asset, log, set_event_policy,
    spawn,
};

use super::{
    Anchor, Animation, ApprovedMap, GameStatus, LocalCollisionSettings, Pose, RemoteEffects,
    RemoteHud, RemotePacket, RuleSet, SpawnGrant, SpectatorController, SpectatorTarget,
    SpectatorUpdate, Vec3, apply_animation, apply_appearance, apply_bump, can_bump,
    capture_animation, capture_appearance, capture_player_camera, capture_wheels,
    configure_remote_collision, set_remote_collision_enabled, wheel_velocities,
};

const DISCOVERY_INTERVAL: Duration = Duration::from_millis(500);
const REMOTE_TIMEOUT: Duration = Duration::from_millis(2500);
const SEND_INTERVAL: Duration = Duration::from_millis(33);
const NATIVE_RESPAWN_TIMEOUT: Duration = Duration::from_secs(10);
const FINISH_CONFIRMATION_TIMEOUT: Duration = Duration::from_millis(750);
const STOPWATCH_SYNC_INTERVAL: Duration = Duration::from_millis(250);
const GHOST_LIFETIME: f32 = 4.0;
const GHOST_ASSET: &str = "/Game/ghosts/ghostCar.ghostCar";
const GHOST_CLASS: &str = "/Game/ghosts/ghostCar.ghostCar_C";
const LOADING_SELECTED_MAP: &str = "Loading server-selected level";
const NATIVE_PAUSE_INPUT: &str = "InpActEvt_pause_K2Node_InputActionEvent_1";
const NATIVE_CAMERA_INPUT: &str = "InpActEvt_toggleSpectatorFreeLook_K2Node_InputActionEvent_0";
const DELETER_DIFFICULTY: &str =
    "currentlLevelID.levelDestructionDifficulty_24_8EA1D3244DAE094ECBAE30B95D1A1896";
const NATIVE_DELETER_CHECK: &str = "handleDeleter";
const NATIVE_FINISH_CAR_EVENT: &str = "reachedFinishLine";
pub(crate) const SPECTATOR_CAMERA_EVENT_POLICY: u32 = 16;
const NATIVE_HOOKS: [(&str, &str); 15] = [
    (
        "/Game/vehicles/newCar/newCar.newCar_C",
        NATIVE_FINISH_CAR_EVENT,
    ),
    (
        "/Game/game/GameModeSinglePlayer.GameModeSinglePlayer_C",
        "playerMapFinish",
    ),
    (
        "/Game/game/GameModeSinglePlayer.GameModeSinglePlayer_C",
        "LevelReset",
    ),
    (
        "/Game/game/leaderboards/leaderboardManager.leaderboardManager_C",
        "submitMapFinishTime",
    ),
    (
        "/Game/GUI/pause/pauseMenuWidget.pauseMenuWidget_C",
        "ActuallyReturnToMenu",
    ),
    (
        "/Game/mainMenu/PC_MainMenu.PC_MainMenu_C",
        NATIVE_PAUSE_INPUT,
    ),
    (
        "/Game/mainMenu/PC_MainMenu.PC_MainMenu_C",
        "InpActEvt_restartLevel_K2Node_InputActionEvent_4",
    ),
    (
        "/Game/mainMenu/PC_MainMenu.PC_MainMenu_C",
        NATIVE_CAMERA_INPUT,
    ),
    (
        "/Game/vehicles/newCar/newCar.newCar_C",
        "InpActEvt_restartLevel_K2Node_InputActionEvent_7",
    ),
    ("/Game/vehicles/newCar/newCar.newCar_C", "Death"),
    (
        "/Game/vehicles/newCar/newCar.newCar_C",
        NATIVE_DELETER_CHECK,
    ),
    (
        "/Game/editor/placeables/piston/piston.piston_C",
        "calculateNewAlpha",
    ),
    (
        "/Game/editor/placeables/rotor/rotor.rotor_C",
        "calculateNewAlpha",
    ),
    (
        "/Game/editor/placeables/traps/beamTrap.beamTrap_C",
        "updateLocation",
    ),
    (
        "/Game/editor/placeables/decor/spinDecor.spinDecor_C",
        "ReceiveTick",
    ),
];

fn needs_native_car_reset(dev_teleport: bool, already_spawned: bool, dead: bool) -> bool {
    !dev_teleport && (already_spawned || dead)
}

fn manual_retry_requested(one_life: bool, restart_input: bool) -> bool {
    !one_life && restart_input
}

fn remote_packet_advances(incoming: &RemotePacket, current: &RemotePacket) -> bool {
    if incoming.round_id != current.round_id {
        return incoming.round_id > current.round_id;
    }
    if incoming.spawn_generation != current.spawn_generation {
        return crate::network::is_newer_sequence(
            incoming.spawn_generation,
            current.spawn_generation,
        );
    }
    incoming.is_newer_than(current.sequence)
}

fn offset_deleter_curve(
    times: &mut [f32],
    positions: &mut [f32],
    spawn_ms: u32,
    difficulty: f32,
) -> bool {
    let Some(end) = times.last().copied() else {
        return false;
    };
    let spawn_seconds = spawn_ms as f32 / 1000.0;
    let offset = spawn_seconds * difficulty;
    if times.len() != positions.len()
        || !offset.is_finite()
        || !end.is_finite()
        || end <= 0.0
        || difficulty <= 0.0
        || !((end + offset).is_finite())
    {
        return false;
    }
    // The Blueprint interpolates the position curve and subtracts a chase
    // distance of 30,000 * (1 - stopwatch / last_key). Moving the time keys
    // also moves last_key, so compensate for that linear term at each key.
    let position_at = |time: f32, position: f32| {
        let life_seconds = time / difficulty;
        let old_fraction = life_seconds / end;
        let shifted_fraction = (life_seconds + spawn_seconds) / (end + offset);
        position - 30_000.0 * (shifted_fraction - old_fraction)
    };
    if times
        .iter()
        .zip(positions.iter())
        .any(|(&time, &position)| {
            !(time + offset).is_finite() || !position_at(time, position).is_finite()
        })
    {
        return false;
    }
    for (time, position) in times.iter_mut().zip(positions.iter_mut()) {
        *position = position_at(*time, *position);
        *time += offset;
    }
    true
}

pub(crate) fn managed_restart_input(class: &str, name: &str) -> bool {
    (class.eq_ignore_ascii_case("PC_MainMenu_C")
        && name.eq_ignore_ascii_case("InpActEvt_restartLevel_K2Node_InputActionEvent_4"))
        || (class.eq_ignore_ascii_case("newCar_C")
            && name.eq_ignore_ascii_case("InpActEvt_restartLevel_K2Node_InputActionEvent_7"))
}

pub(crate) fn native_car_death(class: &str, name: &str) -> bool {
    class.eq_ignore_ascii_case("newCar_C") && name.eq_ignore_ascii_case("Death")
}

pub(crate) fn native_finish_event(class: &str, name: &str) -> bool {
    (class.eq_ignore_ascii_case("newCar_C") && name.eq_ignore_ascii_case(NATIVE_FINISH_CAR_EVENT))
        || (class.eq_ignore_ascii_case("GameModeSinglePlayer_C")
            && name.eq_ignore_ascii_case("playerMapFinish"))
}

pub(crate) fn native_deleter_check(class: &str, name: &str) -> bool {
    class.eq_ignore_ascii_case("newCar_C") && name.eq_ignore_ascii_case(NATIVE_DELETER_CHECK)
}

fn personal_deleter_owner(local_car: Object, car: Object, owner: Object) -> bool {
    !local_car.is_null() && car == local_car && owner == local_car
}

pub(crate) fn spectator_camera_input(class: &str, name: &str) -> bool {
    class.eq_ignore_ascii_case("PC_MainMenu_C") && name.eq_ignore_ascii_case(NATIVE_CAMERA_INPUT)
}

fn managed_travel_phase(phase: u8) -> bool {
    // Loading, staging, countdown, and racing (including a late reconnect).
    matches!(phase, 2..=5)
}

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

fn stop_car_physics(car: Object) {
    let mesh = car.get_object("Mesh");
    let body = if mesh.valid() {
        mesh
    } else {
        car.get_object("RootComponent")
    };
    let _ = body.invoke(
        "SetAllPhysicsLinearVelocity",
        &[
            Arg::vec3("NewVel", [0.0; 3]),
            Arg::bool("bAddToCurrent", false),
        ],
    );
    let _ = body.invoke(
        "SetAllPhysicsAngularVelocityInDegrees",
        &[
            Arg::vec3("NewAngVel", [0.0; 3]),
            Arg::bool("bAddToCurrent", false),
        ],
    );
}

fn keep_native_world_running(managed: bool, phase: u8, selected_world_ready: bool) -> bool {
    managed && matches!(phase, 2..=6) && selected_world_ready
}

fn native_handoff_pending(warping: Option<bool>, waiting_for_level: Option<bool>) -> bool {
    warping == Some(true) || waiting_for_level == Some(true)
}

fn native_start_replaced(old: Object, current: Object) -> bool {
    !current.is_null() && current != old
}

/// A managed round must never become native-ready until the pawn that will
/// receive its server grant belongs to the current world.  A valid weak
/// handle can still refer to the previous world during travel.
fn local_car_ready_for_gameplay(car_valid: bool, same_world: bool) -> bool {
    car_valid && same_world
}

fn visual_delta_since(last: &mut Option<Instant>, now: Instant) -> f32 {
    last.replace(now).map_or(0.016, |last| {
        now.duration_since(last).as_secs_f32().clamp(0.0, 0.1)
    })
}

fn retain_readiness_during_respawn(phase: u8, current_spawn: bool, applying_spawn: bool) -> bool {
    applying_spawn || (phase == 5 && current_spawn)
}

fn is_managed_car(class: &str) -> bool {
    class.eq_ignore_ascii_case("newCar_C")
}

fn campaign_anchor_matches(marker: Vec3, expected_marker: Vec3, anchor: &Anchor) -> bool {
    // The CSV records the start actor, not the car's spawn. Require the live
    // actor to match that marker, and let Neodash calculate the actual pose.
    marker.finite()
        && expected_marker.finite()
        && anchor.position.finite()
        && anchor.rotation.finite()
        && marker.distance(expected_marker) <= 50.0
        && anchor.position.distance(marker) <= 3_000.0
}

fn native_load_binding_matches(session_id: &str, map: &ApprovedMap, requested: &str) -> bool {
    !session_id.is_empty()
        && map.content_verified
        && map.id == session_id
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
    fn match_phase(&self) -> u8;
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
        camera: Option<CameraPose>,
    );
    fn select_map(&mut self, id: String);
    fn set_native_start_anchor_verified(&mut self, verified: bool);
    fn set_native_finish_hook_supported(&mut self, supported: bool);
    fn report_native_ready(&mut self) -> bool;
    fn request_retry(&mut self);
    fn report_death(&mut self) -> bool;
    fn report_finish(&mut self) -> bool;
}

#[derive(Clone, Copy, Debug)]
struct RemoteActor {
    object: Object,
    animation: VehicleAnimation,
    drift_trail: DriftTrail,
    life: (u32, u32),
    collision_enabled: bool,
    collision_configured: bool,
    next_collision_attempt: Instant,
    reported_spawn_failure: bool,
}

impl RemoteActor {
    fn destroy(mut self) {
        if self.object.valid() {
            self.drift_trail.clear(self.object);
            let _ = self.object.invoke("K2_DestroyActor", &[]);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingSpawn {
    grant: SpawnGrant,
    deadline: Instant,
    reset_started: bool,
    blocker: &'static str,
    dev_teleport: bool,
    spawn_slot: u8,
    race_elapsed_ms: u32,
    deleter_rebased: bool,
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
    replaced_start_line: Object,
    native_load_timed_out: bool,
    next_managed_travel_attempt: Option<Instant>,
    requested_travel: String,
    return_to_menu_epoch: Option<u32>,
    native_race_started: Option<(u32, u32)>,
    next_main_menu_probe: Option<Instant>,
    native_menu_exit_pending: bool,
    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    dev_motion_probe: Option<(Instant, u32)>,
    last_travel_blocker: &'static str,
    pending_spawn: Option<PendingSpawn>,
    authorized_spawn: Option<(u32, u32)>,
    allow_managed_reset: bool,
    finish_hook_ready: bool,
    pending_restart_input: bool,
    pending_spectator_camera_input: bool,
    may_switch_spectator_camera: bool,
    pending_native_death: Object,
    retry_requested: Option<Instant>,
    reported_death: bool,
    spectator: SpectatorController,
    remote_effects: RemoteEffects,
    pending_finish: bool,
    finish_reported_at: Option<Instant>,
    finished_car: Object,
    finished_physics: Object,
    managed_match: bool,
    managed_race: bool,
    one_life_match: bool,
    practice_tainted: bool,
    timer_original: Option<(f32, f32)>,
    timer_instance: Object,
    managed_deleter_enabled: bool,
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
    next_remote_hud_update: Option<Instant>,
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
    next_native_hook: usize,
    next_anchor_check: Option<Instant>,
    next_ghost_resolve: Option<Instant>,
    ghost_load_attempted: bool,
    next_ghost_manager_resolve: Option<Instant>,
    next_deleter_resolve: Option<Instant>,
    next_stopwatch_resolve: Option<Instant>,
    next_stopwatch_sync: Option<Instant>,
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
            replaced_start_line: Object::default(),
            native_load_timed_out: false,
            next_managed_travel_attempt: None,
            requested_travel: String::new(),
            return_to_menu_epoch: None,
            native_race_started: None,
            next_main_menu_probe: None,
            native_menu_exit_pending: false,
            #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
            dev_motion_probe: None,
            last_travel_blocker: "",
            pending_spawn: None,
            authorized_spawn: None,
            allow_managed_reset: false,
            finish_hook_ready: false,
            pending_restart_input: false,
            pending_spectator_camera_input: false,
            may_switch_spectator_camera: false,
            pending_native_death: Object::default(),
            retry_requested: None,
            reported_death: false,
            spectator: SpectatorController::default(),
            remote_effects: RemoteEffects::default(),
            pending_finish: false,
            finish_reported_at: None,
            finished_car: Object::default(),
            finished_physics: Object::default(),
            managed_match: false,
            managed_race: false,
            one_life_match: false,
            practice_tainted: false,
            timer_original: None,
            timer_instance: Object::default(),
            managed_deleter_enabled: false,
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
            next_remote_hud_update: None,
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
            next_native_hook: 0,
            next_anchor_check: None,
            next_ghost_resolve: None,
            ghost_load_attempted: false,
            next_ghost_manager_resolve: None,
            next_deleter_resolve: None,
            next_stopwatch_resolve: None,
            next_stopwatch_sync: None,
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

    pub fn take_native_menu_exit(&mut self) -> bool {
        std::mem::take(&mut self.native_menu_exit_pending)
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_spawn_applied(&self, round: u32, generation: u32) -> bool {
        self.status.gameplay_ready && self.authorized_spawn == Some((round, generation))
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_campaign_spawn_applied(&self, epoch: u32, round: u32) -> bool {
        self.epoch == epoch
            && self.native_start_anchor_verified
            && self.finish_hook_ready
            && self.dev_spawn_applied(round, 1)
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_campaign_remote_car(&self, epoch: u32, round: u32) -> Option<u32> {
        if self.remotes.len() != 1 {
            return None;
        }
        let (&id, remote) = self.remotes.iter().next()?;
        let actor = self.actors.get(&id)?.object;
        (remote.packet.map_epoch == epoch
            && remote.packet.round_id == round
            && remote.packet.spawn_generation == 1
            && remote.last_received.elapsed() < Duration::from_millis(500)
            && actor.valid()
            && actor.world() == self.world
            && actor.get_bool("bHidden") == Some(false)
            && actor.get_object("Mesh").get_bool("bVisible") == Some(true))
        .then_some(id)
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_simulate_crash(&mut self) -> bool {
        if !self.one_life_match || !self.synchronized || !self.local_car.valid() {
            return false;
        }
        // Use Neodash's trap death so the test exercises the same hook,
        // effects, server action and spectator transition as a real crash.
        if !self.local_car.invoke("Death", &[Arg::int("death_type", 1)]) {
            return false;
        }
        self.enqueue_native_death(self.local_car);
        true
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_observe_motion(&mut self) {
        self.dev_motion_probe = Some((Instant::now(), 0));
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_cross_finish(&self) -> bool {
        if self.active_level != "level2-05s" || !self.synchronized || !self.local_car.valid() {
            return false;
        }
        let Some(origin) = self.read_world_origin() else {
            return false;
        };
        let Some(position) = self
            .local_car
            .call("K2_GetActorLocation", &[], "ReturnValue")
            .and_then(|value| value.vec3())
        else {
            return false;
        };
        let world =
            std::array::from_fn::<_, 3, _>(|i| f64::from(origin[i]) + f64::from(position[i]));
        if world
            .into_iter()
            .zip([238_858.174, 707.482, 1_157.210])
            .any(|(actual, expected)| (actual - expected).abs() > 100.0)
        {
            return false;
        }
        let mesh = self.local_car.get_object("Mesh");
        let heading = 4.202_319_f32.to_radians();
        mesh.invoke(
            "SetAllPhysicsLinearVelocity",
            &[
                Arg::vec3(
                    "NewVel",
                    [heading.cos() * 8_000.0, heading.sin() * 8_000.0, 0.0],
                ),
                Arg::bool("bAddToCurrent", false),
            ],
        )
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn dev_remote_players(&self) -> Vec<(u32, u32, u64, bool)> {
        let mut players = self
            .remotes
            .iter()
            .map(|(&id, state)| {
                let rendered = self
                    .actors
                    .get(&id)
                    .is_some_and(|actor| actor.object.valid());
                (
                    id,
                    state.packet.spawn_generation,
                    state.last_received.elapsed().as_millis() as u64,
                    rendered,
                )
            })
            .collect::<Vec<_>>();
        players.sort_unstable_by_key(|player| player.0);
        players
    }
    pub fn enqueue_restart_input(&mut self) {
        self.pending_restart_input = true;
    }
    pub fn enqueue_spectator_camera_input(&mut self) {
        self.pending_spectator_camera_input = true;
    }
    pub fn enqueue_native_death(&mut self, car: Object) {
        if car == self.local_car {
            self.pending_native_death = car;
        }
    }
    pub fn enqueue_finish(&mut self, object: Object) {
        if !object.is_null() && (object == self.local_car || object == self.game_mode) {
            self.pending_finish = true;
        }
    }

    pub fn native_pause_open(&self) -> bool {
        self.managed_match
            && self.synchronized
            && self.controller.get_bool("isInPauseMenu") == Some(true)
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
        self.release_finished_car();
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
        self.spectator.restore(self.local_car);
        self.emergency_disable_contacts();
        self.emergency_restore_collision();
        self.restore_server_rules();
        for (_, actor) in self.actors.drain() {
            actor.destroy();
        }
        self.remotes.clear();
        self.hud.clear();
        set_event_policy(0);
    }

    /// Idempotent game-thread fault unwind. Keep the taint policy alive so a
    /// modified run cannot publish a native leaderboard result after a fault.
    pub fn fault_cleanup(&mut self) {
        self.spectator.restore(self.local_car);
        self.emergency_disable_contacts();
        self.emergency_restore_collision();
        self.restore_server_rules();
        for (_, actor) in self.actors.drain() {
            actor.destroy();
        }
        self.remotes.clear();
        self.hud.clear();
        self.managed_match = false;
        self.managed_race = false;
        self.synchronized = false;
        self.gameplay_ready = false;
        self.managed_input_held = false;
        self.session_active = false;
        self.allow_managed_reset = false;
        self.native_start_anchor_verified = false;
        self.native_load_deadline = None;
        self.native_load_timed_out = false;
        self.requested_travel.clear();
        self.pending_spawn = None;
        self.authorized_spawn = None;
        self.pending_restart_input = false;
        self.pending_spectator_camera_input = false;
        self.may_switch_spectator_camera = false;
        self.pending_native_death = Object::default();
        self.retry_requested = None;
        self.reported_death = false;
        self.pending_finish = false;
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
        self.publish_event_policy(self.native_loading_reset_allowed(Instant::now()));
        net.set_native_start_anchor_verified(false);
        net.set_native_finish_hook_supported(false);
    }

    fn clear_world_replication(&mut self) {
        #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
        {
            self.dev_motion_probe = None;
        }
        self.release_finished_car();
        self.spectator.restore(self.local_car);
        self.remote_effects.reset();
        self.emergency_disable_contacts();
        for (_, actor) in self.actors.drain() {
            actor.destroy();
        }
        self.remotes.clear();
        self.hud.clear();
        self.scalar_speeds.clear();
        self.synchronized = false;
        self.gameplay_ready = false;
        self.native_start_anchor_verified = false;
        self.next_anchor_check = None;
        self.next_ghost_resolve = None;
        self.ghost_load_attempted = false;
        self.next_ghost_manager_resolve = None;
        self.next_deleter_resolve = None;
        self.next_stopwatch_resolve = None;
        self.next_stopwatch_sync = None;
        self.pending_spawn = None;
        self.authorized_spawn = None;
        self.ghost_class = Object::default();
        self.ghost_manager = Object::default();
        self.last_appearance_capture = None;
        self.last_visual_update = None;
        self.next_remote_hud_update = None;
        self.last_send = None;
        self.last_lifetime_refresh = None;
        self.shared_level_seconds = -1.0;
        self.shared_level_sample = None;
        self.allow_managed_reset = false;
        self.pending_restart_input = false;
        self.pending_spectator_camera_input = false;
        self.may_switch_spectator_camera = false;
        self.pending_native_death = Object::default();
        self.retry_requested = None;
        self.reported_death = false;
        self.pending_finish = false;
        self.discard_local_correction = true;
        self.local_collision.restore_local();
        self.bump_needs_rearm = true;
        self.bump_allowance = 300.0;
    }

    fn status(&mut self, value: impl Into<String>) {
        self.status = GameStatus {
            level_name: self.active_level.clone(),
            status: value.into(),
            remote_visible_count: self.actors.values().filter(|a| a.object.valid()).count() as u32,
            gameplay_ready: self.gameplay_ready,
            native_stopwatch_seconds: None,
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
        let managed = net.managed_match();
        let car = if managed {
            Object::default()
        } else {
            self.controller.get_object("carRef")
        };
        let pawn = if managed || !car.valid() {
            self.controller
                .call("K2_GetPawn", &[], "ReturnValue")
                .and_then(|v| v.object())
                .unwrap_or_default()
        } else {
            Object::default()
        };
        self.local_car = if managed {
            // The controller possesses BP_BlueWarp_C during level travel.
            // Only its actual driving pawn can receive a multiplayer spawn.
            if pawn.valid() && is_managed_car(&pawn.class_name()) {
                pawn
            } else {
                Object::default()
            }
        } else if car.valid() {
            car
        } else {
            pawn
        };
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
                && self.deleter_controller.get_object("carRef") == self.local_car
                && !self.local_car.is_null()
            {
                self.deleter_controller
            } else {
                if self
                    .next_deleter_resolve
                    .is_none_or(|deadline| now >= deadline)
                {
                    self.next_deleter_resolve = Some(now + DISCOVERY_INTERVAL);
                    self.personal_deleter(self.local_car).unwrap_or_default()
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
                if self.deleter_original.is_none()
                    && let Some(original) = deleter.get_bool("ambienceMode")
                    && deleter.invoke("disableDeleterForAmbienceMode", &[])
                {
                    self.deleter_original = Some(original);
                }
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
            Some(state) if !remote_packet_advances(&converted, &state.packet) => {}
            Some(state) => {
                if converted.spawn_generation != state.packet.spawn_generation {
                    state.contact.reset();
                    state.wheel_contact.reset();
                }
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
        if self.spectator.target_id() == Some(id) {
            self.spectator.detach_target();
        }
        if let Some(actor) = self.actors.remove(&id) {
            actor.destroy();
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
        self.ghost_class = find(GHOST_CLASS);
        if !self.ghost_class.valid() && !self.ghost_load_attempted && !self.remotes.is_empty() {
            self.ghost_load_attempted = true;
            // The base game may never load its replay class when starting
            // a track without a downloaded leaderboard ghost.
            let asset = load_asset(GHOST_ASSET);
            let generated = asset.get_object("GeneratedClass");
            self.ghost_class = if generated.valid() {
                generated
            } else {
                find(GHOST_CLASS)
            };
            log(if self.ghost_class.valid() {
                "Loaded Neodash's remote car class."
            } else {
                "Could not load Neodash's remote car class."
            });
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

    fn install_native_hooks(&mut self, now: Instant, connected: bool) {
        if self
            .last_hook_attempt
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(125))
        {
            return;
        }
        self.last_hook_attempt = Some(now);
        // A class that has yet to load can still require a global search.
        // Spread these misses across frames and defer the map actors offline.
        let count = if connected { NATIVE_HOOKS.len() } else { 4 };
        let index = self.next_native_hook % count;
        self.next_native_hook = (index + 1) % count;
        let (class, function) = NATIVE_HOOKS[index];
        let wake_after = matches!(function, NATIVE_PAUSE_INPUT | "ActuallyReturnToMenu");
        let installed = if index <= 1 || function == "submitMapFinishTime" {
            guard_script(class, function)
        } else {
            hook(class, function, wake_after)
        };
        if index == 0 {
            self.finish_hook_ready = installed;
        }
    }

    fn publish_event_policy(&self, allow_native_loading_reset: bool) {
        let mut flags = 0u32;
        if self.managed_match {
            flags |= 1;
        }
        if self.practice_tainted {
            flags |= 2;
        }
        if self.managed_race {
            flags |= 4;
        }
        if allow_native_loading_reset {
            flags |= 8;
        }
        if self.may_switch_spectator_camera {
            flags |= SPECTATOR_CAMERA_EVENT_POLICY;
        }
        set_event_policy(flags);
    }

    fn native_loading_reset_allowed(&self, now: Instant) -> bool {
        self.managed_match
            && self.session_active
            && self
                .native_load_deadline
                .is_some_and(|deadline| now < deadline)
            && self.native_load_epoch == self.epoch
            && self.game_instance.valid()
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
            )
    }

    fn native_handoff_pending(&self) -> bool {
        native_handoff_pending(
            self.game_mode.get_bool("isWarpingtoNewMap"),
            self.game_mode.get_bool("waitingForLoadLevelFinish"),
        )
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
        if !matches!(name, "updateLocation" | "calculateNewAlpha" | "ReceiveTick")
            || !self.synchronized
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
        if self.remotes.is_empty() {
            return;
        }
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
        let Some(origin) = self.read_world_origin() else {
            return;
        };
        let motion_time = now.duration_since(self.motion_origin).as_secs_f64();
        let refresh_lifetime = self
            .last_lifetime_refresh
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1));
        if refresh_lifetime {
            self.last_lifetime_refresh = Some(now);
        }
        let local_absolute = if bump_ready {
            self.local_car
                .call("K2_GetActorLocation", &[], "ReturnValue")
                .and_then(|value| value.vec3())
                .map(|position| {
                    std::array::from_fn(|i| f64::from(position[i]) + f64::from(origin[i]))
                })
                .unwrap_or([f64::NAN; 3])
        } else {
            [f64::NAN; 3]
        };
        let mut local_contact = None;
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
                animation: VehicleAnimation::default(),
                drift_trail: DriftTrail::default(),
                life: (state.packet.round_id, state.packet.spawn_generation),
                collision_enabled: false,
                collision_configured: false,
                next_collision_attempt: now,
                reported_spawn_failure: false,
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
                    for component in [
                        "Mesh",
                        "wheelBackLeft",
                        "wheelBackRight",
                        "wheelFrontLeft",
                        "wheelFrontRight",
                    ] {
                        let mesh = candidate.get_object(component);
                        if mesh.valid() {
                            let _ = mesh.invoke(
                                "SetVisibility",
                                &[
                                    Arg::bool("bNewVisibility", true),
                                    Arg::bool("bPropagateToChildren", false),
                                ],
                            );
                            let _ = mesh.invoke(
                                "SetHiddenInGame",
                                &[
                                    Arg::bool("NewHidden", false),
                                    Arg::bool("bPropagateToChildren", false),
                                ],
                            );
                        }
                    }
                    let _ = candidate
                        .invoke("SetLifeSpan", &[Arg::float("InLifespan", GHOST_LIFETIME)]);
                    actor.object = candidate;
                    actor.animation = VehicleAnimation::default();
                    actor.drift_trail = DriftTrail::default();
                    log(&format!("Created remote car for player {id}."));
                    actor.collision_enabled = false;
                    actor.collision_configured = false;
                    actor.next_collision_attempt = now;
                    state.next_identity_refresh = now;
                    state.display_name.clear();
                    state.appearance_applied = false;
                    state.appearance_attempts = 0;
                    state.next_appearance_attempt = now;
                } else if !actor.reported_spawn_failure {
                    actor.reported_spawn_failure = true;
                    log(&format!(
                        "Native spawn returned no remote car for player {id}."
                    ));
                }
            }
            if !actor.object.valid() {
                continue;
            }
            let life = (state.packet.round_id, state.packet.spawn_generation);
            if actor.life != life {
                actor.drift_trail.clear(actor.object);
                actor.life = life;
            }
            if refresh_lifetime {
                let _ = actor
                    .object
                    .invoke("SetLifeSpan", &[Arg::float("InLifespan", GHOST_LIFETIME)]);
            }
            if bump_ready && !actor.collision_configured && now >= actor.next_collision_attempt {
                actor.next_collision_attempt = now + Duration::from_secs(1);
                actor.collision_configured =
                    configure_remote_collision(actor.object, self.local_car);
            }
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
            #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
            if let Some((started, frames)) = &mut self.dev_motion_probe {
                if now.saturating_duration_since(*started) > Duration::from_secs(35) {
                    self.dev_motion_probe = None;
                } else if state.motion.between_moving_snapshots(motion_time)
                    && actor.object.get_bool("bHidden") == Some(false)
                    && actor.object.get_object("Mesh").get_bool("bVisible") == Some(true)
                    && actor
                        .object
                        .call("K2_GetActorLocation", &[], "ReturnValue")
                        .and_then(|value| value.vec3())
                        .is_some_and(|actual| {
                            actual
                                .into_iter()
                                .zip(local)
                                .all(|(a, b)| (a - b).abs() < 1.0)
                        })
                {
                    *frames += 1;
                    if *frames >= 30
                        && now.saturating_duration_since(*started) >= Duration::from_secs(2)
                    {
                        log(&format!(
                            "Native remote interpolation verified (pid {}, epoch {}, round {}, player {id}, generation {}, matching frames {}).",
                            std::process::id(),
                            self.epoch,
                            state.packet.round_id,
                            state.packet.spawn_generation,
                            *frames,
                        ));
                        self.dev_motion_probe = None;
                    }
                }
            }
            if enable_after_move {
                actor.collision_enabled = self.local_collision.enable_local(self.local_car)
                    && set_remote_collision_enabled(actor.object, true);
                if !actor.collision_enabled {
                    state.contact.reset();
                }
            }
            apply_animation(
                actor.object,
                pose.animation,
                visual_delta,
                &mut actor.animation,
            );
            self.remote_effects.update_drift(
                actor.object,
                &mut actor.drift_trail,
                pose.animation.flags & 3 == 3,
            );
            if actor.collision_enabled {
                let local = local_contact.get_or_insert_with(|| {
                    let wheels = capture_wheels(self.local_car)?;
                    Some((wheels, wheel_velocities(self.local_car, &wheels)?))
                });
                if let (Some((local_wheels, velocities)), Some(remote_wheels)) =
                    (*local, capture_wheels(actor.object))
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
                let name = net.player_name(id);
                state.next_identity_refresh = now + DISCOVERY_INTERVAL;
                if !name.is_empty() && state.display_name != name {
                    state.display_name = name;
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

    fn update_remote_hud(&mut self, now: Instant) {
        if self.next_remote_hud_update.is_some_and(|next| now < next) {
            return;
        }
        self.next_remote_hud_update = Some(now + Duration::from_millis(50));
        let time = now.duration_since(self.motion_origin).as_secs_f64();
        for (&id, state) in &self.remotes {
            self.hud.update(
                self.world,
                id,
                state.motion.sample(time).progress,
                &state.display_name,
            );
        }
    }

    fn update_spectator(
        &mut self,
        net: &crate::network::NetworkManager,
        cycle: bool,
        toggle_view: bool,
        now: Instant,
        delta: f32,
    ) -> bool {
        if !net.is_eliminated() || net.match_phase() != 5 {
            self.spectator.restore(self.local_car);
            return false;
        }
        let Some(origin) = self.read_world_origin() else {
            return true;
        };
        let motion_time = now.duration_since(self.motion_origin).as_secs_f64();
        let targets: Vec<_> = self
            .actors
            .iter()
            .filter_map(|(&player_id, actor)| {
                let pose = self.remotes.get(&player_id)?.motion.sample(motion_time);
                Some(SpectatorTarget {
                    player_id,
                    actor: actor.object,
                    position: std::array::from_fn(|i| {
                        (pose.position[i] - f64::from(origin[i])) as f32
                    }),
                    yaw: pose.rotation[1] as f32,
                    camera: pose.camera,
                })
            })
            .collect();
        let car = if self.local_car.valid() {
            self.local_car
        } else {
            let car = self.controller.get_object("carRef");
            if car.valid() && car.world() == self.world {
                car
            } else {
                Object::default()
            }
        };
        let can_use_controls = !self.native_pause_open();
        if toggle_view && can_use_controls && !targets.is_empty() {
            self.spectator.toggle_view();
        }
        let view = self.spectator.update(
            car,
            self.controller,
            &targets,
            cycle && can_use_controls,
            origin,
            delta,
        );
        match view {
            SpectatorUpdate::Following(id, mode) => {
                let name = crate::ui::banner_label(&net.get_player_name(id), 24);
                self.status(format!(
                    "Spectating {name} · {mode} · F Camera · R Next player"
                ));
            }
            SpectatorUpdate::WaitingForRacer => {
                self.status("Spectating · Waiting for an active racer")
            }
            SpectatorUpdate::Unavailable => {
                self.status("Spectating · Waiting for the race camera");
            }
        }
        true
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
        let Some((start, anchor)) = self.native_start_anchor() else {
            return;
        };
        let verified = if map.local_campaign {
            let origin = self.world_origin();
            start
                .call("K2_GetActorLocation", &[], "ReturnValue")
                .and_then(|value| value.vec3())
                .is_some_and(|position| {
                    campaign_anchor_matches(
                        Vec3 {
                            x: position[0] + origin[0] as f32,
                            y: position[1] + origin[1] as f32,
                            z: position[2] + origin[2] as f32,
                        },
                        expected.position,
                        &anchor,
                    )
                })
        } else {
            anchor.matches(&expected)
        };
        if verified {
            self.native_start_anchor_verified = true;
            net.set_native_start_anchor_verified(true);
            log(&format!("Native start verified: {}", map.native_id));
        }
    }

    fn native_start_anchor(&self) -> Option<(Object, Anchor)> {
        let start = self.native_start_line();
        if !native_start_replaced(self.replaced_start_line, start) {
            return None;
        }
        let values = start.call_multi(
            "calculateSpawnLocation",
            &[],
            &["spawnLocation", "spawnRotation"],
        )?;
        let [position, rotation] = values.as_slice() else {
            return None;
        };
        let position = position.vec3()?;
        let rotation = rotation.vec3()?;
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
        Some((start, anchor))
    }

    fn native_start_line(&self) -> Object {
        let car_start = self.local_car.get_object("startLineRef");
        if car_start != self.replaced_start_line
            && car_start.valid()
            && car_start.world() == self.world
        {
            return car_start;
        }
        let start = find_first("startLine_C");
        if start.valid() && start.world() == self.world {
            start
        } else {
            Object::default()
        }
    }

    fn receive_spawn<N: NetworkPort>(&mut self, net: &mut N, now: Instant) {
        if let Some(grant) = net.take_spawn_grant() {
            self.retry_requested = None;
            self.pending_spawn = Some(PendingSpawn {
                grant: SpawnGrant {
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
                },
                deadline: now + NATIVE_RESPAWN_TIMEOUT,
                reset_started: false,
                blocker: "waiting for the verified native start",
                dev_teleport: grant.dev_teleport,
                spawn_slot: grant.spawn_slot,
                race_elapsed_ms: grant.race_elapsed_ms,
                deleter_rebased: false,
            });
        }
        let Some(pending) = self.pending_spawn else {
            return;
        };
        if !grant_is_current(
            pending.grant,
            self.epoch,
            net.round_id(),
            net.spawn_generation(),
            true,
        ) {
            self.pending_spawn = None;
        } else if now >= pending.deadline {
            self.pending_spawn = None;
            self.native_start_anchor_verified = false;
            net.set_native_start_anchor_verified(false);
            log(&format!(
                "Neodash spawn timed out for {} (round {}, generation {}): {}.",
                self.active_level,
                pending.grant.round_id,
                pending.grant.spawn_generation,
                pending.blocker
            ));
        }
    }

    fn apply_spawn<N: NetworkPort>(&mut self, net: &N) {
        let Some(mut pending) = self.pending_spawn else {
            return;
        };
        if !self.native_start_anchor_verified {
            return;
        }
        let grant = pending.grant;
        if !pending.reset_started {
            if !self.gameplay_ready {
                pending.blocker = "waiting for the current world pawn";
                self.pending_spawn = Some(pending);
                return;
            }
            let reset_car = needs_native_car_reset(
                pending.dev_teleport,
                self.authorized_spawn.is_some() || pending.race_elapsed_ms != 0,
                self.local_car.get_bool("isDead") == Some(true),
            );
            if reset_car {
                // These are the same arguments as the car's native R input.
                // Reset only the authorized pawn and keep the current world.
                self.allow_managed_reset = true;
                self.discard_local_correction = true;
                self.publish_event_policy(true);
                let reset = self.local_car.invoke(
                    "resetCar",
                    &[Arg::bool("resetCamera", true), Arg::bool("newLevel", false)],
                );
                self.allow_managed_reset = false;
                self.publish_event_policy(false);
                if !reset {
                    pending.blocker = "native resetCar could not be called";
                    self.pending_spawn = Some(pending);
                    return;
                }
                self.on_local_restart();
            }
            pending.reset_started = true;
        }
        if !pending.deleter_rebased
            && !pending.dev_teleport
            && pending.race_elapsed_ms != 0
            && net.rules().deleter_enabled
            && net.rules().timer_enabled
        {
            if !self.rebase_deleter(pending.race_elapsed_ms) {
                pending.blocker = "waiting for Neodash's Deleter schedule";
                self.pending_spawn = Some(pending);
                return;
            }
            pending.deleter_rebased = true;
        }
        let blocked = if !self.gameplay_ready {
            Some("waiting for the current world pawn")
        } else if self.local_car.get_bool("isDead") == Some(true) {
            Some("native pawn is still dead")
        } else if self.local_car.get_bool("isInSpawnAnimation") == Some(true) {
            Some("native spawn animation is still active")
        } else {
            None
        };
        if let Some(blocker) = blocked {
            pending.blocker = blocker;
            self.pending_spawn = Some(pending);
            return;
        }
        let Some(origin) = self.read_world_origin() else {
            pending.blocker = "native world origin unavailable";
            self.pending_spawn = Some(pending);
            return;
        };
        let mut position = [
            (f64::from(grant.origin[0]) + f64::from(grant.pose.position.x) - f64::from(origin[0]))
                as f32,
            (f64::from(grant.origin[1]) + f64::from(grant.pose.position.y) - f64::from(origin[1]))
                as f32,
            (f64::from(grant.origin[2]) + f64::from(grant.pose.position.z) - f64::from(origin[2]))
                as f32,
        ];
        let mut rotation = [
            grant.pose.rotation.x,
            grant.pose.rotation.y,
            grant.pose.rotation.z,
        ];
        if net.approved_map().local_campaign && !pending.dev_teleport {
            // The grant still authorizes the round, life and epoch. For this
            // loopback catalog only, resolve its marker to Neodash's spawn.
            let Some((_, anchor)) = self.native_start_anchor() else {
                pending.blocker = "native start marker unavailable after reset";
                self.pending_spawn = Some(pending);
                return;
            };
            if !anchor.position.finite() || !anchor.rotation.finite() {
                pending.blocker = "native start returned an invalid pose";
                self.pending_spawn = Some(pending);
                return;
            }
            let [offset_x, offset_y] =
                crate::protocol::spawn_grid_offset(pending.spawn_slot, anchor.rotation.y);
            position = [
                anchor.position.x - origin[0] as f32 + offset_x,
                anchor.position.y - origin[1] as f32 + offset_y,
                anchor.position.z - origin[2] as f32,
            ];
            rotation = [anchor.rotation.x, anchor.rotation.y, anchor.rotation.z];
        }
        let moved = self
            .local_car
            .call(
                "K2_SetActorLocationAndRotation",
                &[
                    Arg::vec3("NewLocation", position),
                    Arg::rot3("NewRotation", rotation),
                    Arg::bool("bSweep", false),
                    Arg::bool("bTeleport", true),
                ],
                "ReturnValue",
            )
            .and_then(|value| value.boolean())
            .unwrap_or(false);
        if !moved {
            pending.blocker = "native pawn rejected the authorized pose";
            self.pending_spawn = Some(pending);
            return;
        }
        stop_car_physics(self.local_car);
        self.authorized_spawn = Some((grant.round_id, grant.spawn_generation));
        self.native_race_started = Some((grant.map_epoch, grant.round_id));
        self.reported_death = false;
        self.next_stopwatch_sync = None;
        self.discard_local_correction = true;
        self.emergency_disable_contacts();
        self.local_collision.restore_local();
        self.bump_needs_rearm = true;
        self.bump_allowance = 300.0;
        self.pending_spawn = None;
        self.last_send = None;
        #[cfg(feature = "dev-tools")]
        log(&format!(
            "Applied native spawn for {} (pid {}, epoch {}, round {}, generation {}, chase offset {} ms).",
            self.active_level,
            std::process::id(),
            grant.map_epoch,
            grant.round_id,
            grant.spawn_generation,
            pending.race_elapsed_ms,
        ));
    }

    fn personal_deleter(&self, car: Object) -> Option<Object> {
        if car.is_null() || car != self.local_car || car.world() != self.world {
            return None;
        }
        let deleter = car.get_object("deleterControllerRef");
        (deleter.valid()
            && deleter.world() == self.world
            && personal_deleter_owner(self.local_car, car, deleter.get_object("carRef")))
        .then_some(deleter)
    }

    fn rebase_deleter(&self, race_elapsed_ms: u32) -> bool {
        let Some(deleter) = self.personal_deleter(self.local_car) else {
            return false;
        };
        let Some(mut times) = self
            .game_instance
            .array_f32_read_bounded("deleterTimePoints", 512)
        else {
            return false;
        };
        if times.len() < 2 {
            return true;
        }
        let Some(mut positions) = self
            .game_instance
            .array_f32_read_bounded("deleterPosPoints", 512)
        else {
            return false;
        };
        let Some(difficulty) = self.game_instance.get_float(DELETER_DIFFICULTY) else {
            return false;
        };
        // resetCar copied these arrays from the game instance. Only this
        // client's controller gets the shifted curve for this spawn.
        deleter.array_len("timePointsArray") == times.len()
            && deleter.array_len("positionPointsArray") == positions.len()
            && offset_deleter_curve(&mut times, &mut positions, race_elapsed_ms, difficulty)
            && deleter.array_f32_write("timePointsArray", &times)
            && deleter.array_f32_write("positionPointsArray", &positions)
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
            && self.retry_requested.is_none()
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

    fn hold_finished_car(&mut self) {
        if !self.local_car.valid()
            || self.local_car.world() != self.world
            || self.finished_car == self.local_car
        {
            return;
        }
        self.release_finished_car();
        self.finished_car = self.local_car;
        // Apply the native pawn's finish behavior after server acceptance.
        // Its full solo finish event also drives progression and save logic.
        let _ = self
            .finished_car
            .set("reachedTheFinishLine", Value::Bool(true));
        if let Some(elapsed) = self
            .finished_car
            .call("startStopWatch", &[Arg::bool("stop", true)], "elapsedTime")
            .and_then(|value| value.float())
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        {
            let _ = self
                .finished_car
                .set("lastStopwatchTime", Value::F32(elapsed));
            let _ = self
                .finished_car
                .set("isStopwatchPausedInSpectateMode", Value::Bool(true));
        }
        stop_car_physics(self.finished_car);
        let body = self.finished_car.get_object("Mesh");
        if body
            .call("IsAnySimulatingPhysics", &[], "ReturnValue")
            .and_then(|value| value.boolean())
            == Some(true)
            && body.invoke("SetSimulatePhysics", &[Arg::bool("bSimulate", false)])
        {
            self.finished_physics = body;
        }
        self.emergency_disable_contacts();
        self.local_collision.restore_local();
        #[cfg(feature = "dev-tools")]
        log(&format!(
            "Stopped the finished car (pid {}).",
            std::process::id()
        ));
    }

    fn release_finished_car(&mut self) {
        let body = std::mem::take(&mut self.finished_physics);
        if body.valid() && body.world() == self.world {
            let _ = body.invoke("SetSimulatePhysics", &[Arg::bool("bSimulate", true)]);
        }
        let car = std::mem::take(&mut self.finished_car);
        if car.valid() && car.world() == self.world {
            let _ = car.set("reachedTheFinishLine", Value::Bool(false));
            let _ = car.set("isStopwatchPausedInSpectateMode", Value::Bool(false));
        }
        self.finish_reported_at = None;
    }

    fn world_origin(&self) -> [i32; 3] {
        self.read_world_origin().unwrap_or([0; 3])
    }

    fn read_world_origin(&self) -> Option<[i32; 3]> {
        find("/Script/Engine.Default__GameplayStatics")
            .call(
                "GetWorldOriginLocation",
                &[Arg::object("WorldContextObject", self.world)],
                "ReturnValue",
            )
            .and_then(|value| value.int_vec3())
    }

    fn sync_native_stopwatch(&mut self, net: &crate::network::NetworkManager, now: Instant) {
        let elapsed = net.race_time_seconds();
        if !net.rules().timer_enabled
            || elapsed < 0.0
            || self.authorized_spawn != Some((net.round_id(), net.spawn_generation()))
            || self.pending_spawn.is_some()
            || self.retry_requested.is_some()
        {
            return;
        }
        if self.next_stopwatch_sync.is_none_or(|next| now >= next) {
            self.next_stopwatch_sync = Some(now + STOPWATCH_SYNC_INTERVAL);
            let gameplay = find("/Script/Engine.Default__GameplayStatics");
            if let Some(values) = gameplay.call_multi(
                "GetAccurateRealTime",
                &[Arg::object("WorldContextObject", self.world)],
                &["Seconds", "PartialSeconds"],
            ) && let [seconds, fraction] = values.as_slice()
                && let (Some(seconds), Some(fraction)) = (seconds.int(), fraction.float())
                && let Some(start) = native_stopwatch_start(seconds, fraction, elapsed)
            {
                // The native stopwatch computes real time minus its start
                // and accumulated pause. Escape and retries leave the
                // multiplayer race clock running.
                let _ = self.local_car.set("stopWatchStartTime", Value::F32(start));
                let _ = self.local_car.set("pauseTime", Value::F32(0.0));
                if self.local_car.get_bool("isStopwatchPausedInSpectateMode") == Some(true) {
                    let _ = self
                        .local_car
                        .set("isStopwatchPausedInSpectateMode", Value::Bool(false));
                }
            }
        }
        if !cfg!(feature = "dev-tools") {
            self.status.native_stopwatch_seconds = self
                .local_car
                .call("getStopwatchCurrentTime", &[], "time")
                .and_then(|value| value.float())
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
        }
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

    fn reached_native_main_menu(&mut self, now: Instant) -> bool {
        if self.next_main_menu_probe.is_some_and(|next| now < next) {
            return false;
        }
        self.next_main_menu_probe = Some(now + DISCOVERY_INTERVAL);
        let hud = find_first("HUD_MainMenu_C");
        if !hud.valid() || hud.world() != self.world {
            return false;
        }
        let menu = hud.get_object("activeMenuWidget");
        menu.valid() && menu.get_object("settings").valid()
    }

    // Let Neodash handle its pause widget and input. Clear only the engine's
    // pause on the verified multiplayer world, even while the clock is stale.
    fn resume_managed_world(&self) {
        if !self.locally_paused() {
            return;
        }
        let resumed = find("/Script/Engine.Default__GameplayStatics").call(
            "SetGamePaused",
            &[
                Arg::object("WorldContextObject", self.world),
                Arg::bool("bPaused", false),
            ],
            "ReturnValue",
        );
        if resumed.is_some() && !self.locally_paused() {
            log(&format!(
                "Kept the multiplayer world running with the native menu open (pid {}).",
                std::process::id()
            ));
        }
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
    fn request_managed_travel<N: NetworkPort>(
        &mut self,
        net: &mut N,
        now: Instant,
    ) -> &'static str {
        if !net.has_session() || net.session_map().is_empty() {
            return "Waiting for the match server to assign a level";
        }
        if !managed_travel_phase(net.match_phase()) {
            return "Waiting for the match server to start loading";
        }
        let map = net.approved_map();
        if map.id != net.session_map() {
            return self.travel_blocker("Waiting for the selected map manifest from the lobby");
        }
        if !map.content_verified || map.native_id.is_empty() || map.native_path.is_empty() {
            return self.travel_blocker("Waiting for the installed level to pass verification");
        }
        let returning_to_menu = self.return_to_menu_epoch == Some(self.epoch);
        if returning_to_menu && self.game_mode.class_name() == "GameModeSinglePlayer_C" {
            self.resume_managed_world();
        }
        if !returning_to_menu && self.game_instance.get_bool("isLoadingLevel") == Some(true) {
            return LOADING_SELECTED_MAP;
        }
        let target = format!("{}:{}", map.native_id, map.content_hash);
        if self.requested_travel == target
            && self
                .native_load_deadline
                .is_some_and(|deadline| now < deadline)
        {
            return LOADING_SELECTED_MAP;
        }
        if self
            .next_managed_travel_attempt
            .is_some_and(|retry| now < retry)
        {
            return if self.last_travel_blocker.is_empty() {
                LOADING_SELECTED_MAP
            } else {
                self.last_travel_blocker
            };
        }
        self.next_managed_travel_attempt = Some(now + Duration::from_secs(3));
        let gameplay_mode = self.game_mode.class_name() == "GameModeSinglePlayer_C";
        let on_track = self.local_car.valid() && self.local_car.world() == self.world;
        if returning_to_menu {
            if !self.reached_native_main_menu(now) {
                return self.travel_blocker("Waiting for Neodash to return to its main menu");
            }
        } else if gameplay_mode && on_track {
            // Use the same native entry route as the campaign picker. Starting
            // from the old race can retain its pawn and level actors while the
            // streaming loader is replacing the track.
            if self.game_mode.invoke("returnToMenu", &[]) {
                self.return_to_menu_epoch = Some(self.epoch);
            }
            return self.travel_blocker("Waiting for Neodash to return to its main menu");
        } else if !self.reached_native_main_menu(now) {
            return self.travel_blocker("Waiting for Neodash's main menu to become ready");
        }
        self.return_to_menu_epoch = None;
        // The cooked campaign button calls the map loader already placed in
        // its world. Keep that actor alive for the Blueprint's deferred work.
        let placed = find_first("mapSaverAndLoader_C");
        let placed = if placed.valid() && placed.world() == self.world {
            placed
        } else {
            find("/Game/mainMenu/MainMenuMap.MainMenuMap:PersistentLevel.mapSaver_2")
        };
        let (loader, spawned) = if placed.valid() && placed.world() == self.world {
            (placed, false)
        } else {
            let class = find("/Game/mapSaveAndLoad/mapSaverAndLoader.mapSaverAndLoader_C");
            (spawn(class, self.world, [0.0; 3], [0.0; 3]), true)
        };
        if !loader.valid() {
            return self.travel_blocker("Neodash's map loader is not available in this world");
        }
        let mut args = vec![Arg::string("levelName", map.native_id.clone())];
        let source = self.approved_level_source(&map);
        let fallback = if source.is_none() && !map.custom_content {
            super::campaign::entry(&map.native_id).map(super::campaign::Entry::level_fields)
        } else {
            None
        };
        let fallback_paths = fallback.as_ref().map(|fields| {
            fields
                .iter()
                .map(|(name, _)| format!("levelId.{name}"))
                .collect::<Vec<_>>()
        });
        if let Some(source) = source.as_deref() {
            args.push(Arg::property("levelId", self.game_instance, source));
        } else if let (Some(fields), Some(paths)) = (&fallback, &fallback_paths) {
            args.extend(
                paths
                    .iter()
                    .zip(fields.iter())
                    .map(|(path, (_, value))| Arg::new(path, value.clone())),
            );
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
            if spawned {
                let _ = loader.invoke("K2_DestroyActor", &[]);
            }
            return self.travel_blocker("The selected level is missing its native campaign ID");
        }
        self.native_start_anchor_verified = false;
        net.set_native_start_anchor_verified(false);
        self.requested_travel = target;
        self.native_load_deadline = Some(now + Duration::from_secs(30));
        self.native_load_epoch = self.epoch;
        self.replaced_start_line = self.native_start_line();
        self.native_load_timed_out = false;
        self.gameplay_ready = false;
        self.publish_event_policy(true);
        let game_mode = if map.custom_content { 3 } else { 2 };
        let switched = self
            .game_instance
            .invoke("switchGameMode", &[Arg::int("newGameMode", game_mode)]);
        if !switched {
            self.publish_event_policy(false);
            self.clear_failed_travel();
            if spawned && loader.valid() {
                let _ = loader.invoke("K2_DestroyActor", &[]);
            }
            return self.travel_blocker("Neodash rejected the requested game mode");
        }
        let called = loader.invoke("loadLevelFromIndexOrName", &args);
        if !called {
            self.clear_failed_travel();
            self.publish_event_policy(false);
            if spawned && loader.valid() {
                let _ = loader.invoke("K2_DestroyActor", &[]);
            }
            return self.travel_blocker("Neodash rejected the map load request");
        }
        if let Some(source) = source {
            let _ = self.game_instance.set(
                "currentlLevelID",
                Value::Property {
                    owner: self.game_instance,
                    path: source,
                },
            );
        } else if let Some(fields) = fallback {
            for (name, value) in fields {
                let _ = self
                    .game_instance
                    .set(&format!("currentlLevelID.{name}"), value);
            }
        } else {
            let _ = self.game_instance.set(
                "currentlLevelID.levelName_16_56B9FAFA4240C9D92AB904AE3B064569",
                Value::String(map.native_id.clone()),
            );
            let _ = self.game_instance.set(
                "currentlLevelID.levelDisplayName_19_23FB8975430762D7D162FE813CE1F78E",
                Value::String(map.id),
            );
        }
        self.last_travel_blocker = "";
        log(&format!(
            "Requested native map: {} (pid {}, epoch {}).",
            map.native_id,
            std::process::id(),
            self.epoch
        ));
        LOADING_SELECTED_MAP
    }

    fn travel_blocker(&mut self, message: &'static str) -> &'static str {
        if self.last_travel_blocker != message {
            self.last_travel_blocker = message;
            log(&format!("[RunwayMP] Match travel: {message}.\n"));
        }
        message
    }

    /// A reflected loader failure did not start native travel. Keep none of
    /// its identity around: later map matching must not treat it as approved.
    fn clear_failed_travel(&mut self) {
        self.native_load_deadline = None;
        self.native_load_epoch = 0;
        self.replaced_start_line = Object::default();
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
        } else if self.deleter_original.is_some() && self.deleter_controller.valid() {
            // Neodash can recreate the wall when resetting the same car.
            let _ = self
                .deleter_controller
                .invoke("disableDeleterForAmbienceMode", &[]);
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
            if !self.practice_tainted {
                self.practice_tainted = true;
                self.publish_event_policy(self.native_loading_reset_allowed(Instant::now()));
            }
            return suppress;
        }
        let class = object.class_name();
        if self.managed_match && native_deleter_check(&class, name) {
            // Neodash kills the calling car when it crosses the position in its
            // controller reference. A stale or foreign reference must not run.
            return object == self.finished_car
                || !self.managed_deleter_enabled
                || self.personal_deleter(object).is_none();
        }
        if self.may_switch_spectator_camera && spectator_camera_input(&class, name) {
            self.enqueue_spectator_camera_input();
            return true;
        }
        if self.managed_race && managed_restart_input(&class, name) {
            self.enqueue_restart_input();
            return true;
        }
        if self.managed_race && native_car_death(&class, name) {
            if object == self.finished_car {
                return true;
            }
            self.enqueue_native_death(object);
            return false;
        }
        if name.eq_ignore_ascii_case("LevelReset")
            && class.eq_ignore_ascii_case("GameModeSinglePlayer_C")
        {
            if self.managed_match
                && !self.allow_managed_reset
                && !self.native_loading_reset_allowed(Instant::now())
            {
                return true;
            }
            self.on_local_restart();
            return false;
        }
        if self.managed_match && native_finish_event(&class, name) {
            self.enqueue_finish(object);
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
        self.install_native_hooks(now, net.connected());
        let (packets, left) = net.poll_game_packets();
        let crashes = net.take_remote_crashes();
        if self.synchronized && self.epoch == net.session_epoch() && !crashes.is_empty() {
            let origin = self.world_origin();
            let listener = self
                .controller
                .get_object("PlayerCameraManager")
                .call("GetCameraLocation", &[], "ReturnValue")
                .and_then(|value| value.vec3());
            for crash in crashes {
                if self.remotes.get(&crash.player_id).is_some_and(|remote| {
                    remote.packet.round_id == crash.round_id
                        && remote.packet.spawn_generation == crash.spawn_generation
                }) {
                    self.remove_remote(crash.player_id);
                }
                if self.remote_effects.play_death(
                    self.world,
                    [
                        f64::from(crash.origin_x) + f64::from(crash.pos_x),
                        f64::from(crash.origin_y) + f64::from(crash.pos_y),
                        f64::from(crash.origin_z) + f64::from(crash.pos_z),
                    ],
                    [crash.pitch, crash.yaw, crash.roll],
                    origin,
                    listener,
                ) {
                    log(&format!(
                        "Played remote crash for player {}, life {}.",
                        crash.player_id, crash.spawn_generation
                    ));
                }
            }
        }
        for id in left {
            self.remove_remote(id);
        }
        for packet in packets {
            self.accept_packet(packet, now);
        }
        self.managed_match = net.managed_match();
        self.managed_race = self.managed_match && matches!(net.match_phase(), 3..=6);
        self.managed_deleter_enabled = net.rules().deleter_enabled;
        self.one_life_match = net.one_life_match();
        self.may_switch_spectator_camera = net.match_phase() == 5 && net.is_eliminated();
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
        let restart_input = std::mem::take(&mut self.pending_restart_input);
        let toggle_view = std::mem::take(&mut self.pending_spectator_camera_input);
        let native_death = std::mem::take(&mut self.pending_native_death);
        let may_act = net.match_phase() == 5
            && !net.local_round_complete()
            && self.authorized_spawn == Some((net.round_id(), net.spawn_generation()));
        if self
            .retry_requested
            .is_some_and(|sent| now.duration_since(sent) >= NATIVE_RESPAWN_TIMEOUT)
        {
            self.retry_requested = None;
        }
        if self
            .finish_reported_at
            .is_some_and(|sent| !may_act || now.duration_since(sent) >= FINISH_CONFIRMATION_TIMEOUT)
        {
            self.finish_reported_at = None;
        }
        if std::mem::take(&mut self.pending_finish)
            && may_act
            && self.pending_spawn.is_none()
            && self.retry_requested.is_none()
            && !self.reported_death
            && net.report_finish()
        {
            self.finish_reported_at = Some(now);
            #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
            if net.dev_worker() {
                log(&format!(
                    "Native finish callback (pid {}, epoch {}, round {}, player {}, generation {}).",
                    std::process::id(),
                    net.session_epoch(),
                    net.round_id(),
                    net.get_local_player_id(),
                    net.spawn_generation(),
                ));
            }
        }
        if may_act
            && self.pending_spawn.is_none()
            && self.retry_requested.is_none()
            && self.finish_reported_at.is_none()
        {
            let died = !native_death.is_null() || self.local_car.get_bool("isDead") == Some(true);
            if died && !self.reported_death {
                self.reported_death = net.report_death();
            }
            if !died && manual_retry_requested(self.one_life_match, restart_input) {
                net.request_retry();
                self.retry_requested = Some(now);
                self.discard_local_correction = true;
            }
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
            self.last_travel_blocker = "";
            self.next_managed_travel_attempt = None;
            self.native_load_epoch = 0;
            self.return_to_menu_epoch = None;
            self.native_race_started = None;
            self.next_main_menu_probe = None;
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
        // The shipped Blueprint can return to the menu without calling the
        // hooked event. Only a live race that already applied a spawn can
        // leave this way. A new round's intentional travel stays attached.
        if net.managed_match()
            && net.match_phase() == 5
            && self.native_race_started == Some((net.session_epoch(), net.round_id()))
            && self.return_to_menu_epoch.is_none()
            && self.native_load_deadline.is_none()
            && !self.local_car.valid()
            && self.reached_native_main_menu(now)
        {
            self.native_race_started = None;
            self.native_menu_exit_pending = true;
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
            if !self.native_load_timed_out {
                log(&format!(
                    "Native map handoff timed out for {} (pid {}, mode {}, warping {:?}, waiting {:?}, car {}).",
                    loading_map.native_id,
                    std::process::id(),
                    self.game_mode.class_name(),
                    self.game_mode.get_bool("isWarpingtoNewMap"),
                    self.game_mode.get_bool("waitingForLoadLevelFinish"),
                    self.local_car.valid(),
                ));
            }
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
        if self.game_mode.class_name() == "GM_MainMenu_C" || level.is_empty() {
            if !net.managed_match() && net.host() && !self.last_announced_map.is_empty() {
                net.select_map("");
            }
            self.last_announced_map.clear();
            self.host_map_choice_allowed = !net.managed_match() && net.host();
            self.reset_world_state(net, false);
            self.active_level = level;
            self.epoch = net.session_epoch();
            if net.managed_match() {
                let status = self.request_managed_travel(net, now);
                self.status(status);
            } else {
                self.status("Waiting for level");
            }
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
            if net.managed_match() {
                let status = self.request_managed_travel(net, now);
                self.status(status);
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
            self.clear_failed_travel();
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
            let status = self.request_managed_travel(net, now);
            self.status(status);
            return Ok(());
        }
        if net.managed_match() && self.game_instance.get_bool("isLoadingLevel") != Some(false) {
            self.status("Waiting for native level loading");
            return Ok(());
        }
        if !net.managed_match() && self.active_level != net.session_map() {
            self.reset_world_state(net, true);
            self.status("Server map differs; select it in the native menu");
            return Ok(());
        }
        self.synchronized = true;
        if keep_native_world_running(net.managed_match(), net.match_phase(), self.synchronized) {
            self.resume_managed_world();
        }
        if net.managed_match()
            && self.native_load_deadline.is_some()
            && self.native_handoff_pending()
        {
            // The loader can clear isLoadingLevel before its native LevelReset
            // finishes the warp and transfers the car to the selected start.
            // Keep that reset exempt and withhold Ready until the handoff ends.
            self.gameplay_ready = false;
            self.publish_event_policy(self.native_loading_reset_allowed(now));
            self.status("Waiting for Neodash to finish the level transition");
            return Ok(());
        }
        self.update_server_rules(net);
        self.gameplay_ready = local_car_ready_for_gameplay(
            self.local_car.valid(),
            self.local_car.world() == self.world,
        );
        if net.managed_match() {
            self.receive_spawn(net, now);
        }
        if net.local_round_complete() {
            self.pending_spawn = None;
            self.retry_requested = None;
            self.update_managed_input(net);
            if net.is_finished() {
                self.hold_finished_car();
            }
            let visual_delta = visual_delta_since(&mut self.last_visual_update, now);
            self.update_ghosts(net, now, false, visual_delta);
            self.update_remote_hud(now);
            if !self.update_spectator(net, restart_input, toggle_view, now, visual_delta) {
                self.status("Waiting for the round to end");
            }
            return Ok(());
        }
        if !self.finished_car.is_null() {
            self.release_finished_car();
        }
        if self.spectator.active() {
            self.spectator.restore(self.local_car);
        }
        if !self.gameplay_ready {
            if net.managed_match() {
                let current_spawn =
                    self.authorized_spawn == Some((net.round_id(), net.spawn_generation()));
                // LevelReset can temporarily unpossess the car. NativeNotReady
                // during Racing would remove this player from the whole round.
                if retain_readiness_during_respawn(
                    net.match_phase(),
                    current_spawn,
                    self.pending_spawn.is_some(),
                ) {
                    self.apply_spawn(net);
                    self.status("Waiting for Neodash to respawn the local car");
                    return Ok(());
                }
                net.set_native_start_anchor_verified(false);
                self.native_start_anchor_verified = false;
                self.status("Waiting for Neodash to hand over driving controls");
            } else {
                self.status("Waiting for local car");
            }
            return Ok(());
        }
        if net.managed_match() {
            self.verify_anchor(net);
            if self.native_load_epoch == self.epoch && self.native_start_anchor_verified {
                self.native_load_deadline = None;
                self.native_load_timed_out = false;
                self.replaced_start_line = Object::default();
                self.publish_event_policy(false);
            }
            net.set_native_finish_hook_supported(self.finish_hook_ready);
            let _ = net.report_native_ready();
            self.practice_tainted = true;
            self.apply_spawn(net);
            self.update_managed_input(net);
            if self.pending_spawn.is_some() {
                self.status("Waiting for Neodash to respawn the local car");
                return Ok(());
            }
        }
        let correction = queued_correction;
        if self.discard_local_correction {
            self.discard_local_correction = false;
        } else if let Some(correction) = correction.filter(|p| {
            p.map_epoch == self.epoch
                && (!net.managed_match()
                    || (self.retry_requested.is_none()
                        && !self.reported_death
                        && !net.local_round_complete()
                        && self.authorized_spawn == Some((p.round_id, p.spawn_generation))))
        }) {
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
        let bump_active = net.rules().car_bumps_enabled
            && !self.reported_death
            && !self.locally_paused()
            && can_bump(self.local_car);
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
        let visual_delta = visual_delta_since(&mut self.last_visual_update, now);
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
        self.update_remote_hud(now);
        if self
            .last_send
            .is_none_or(|last| now.duration_since(last) >= SEND_INTERVAL)
            && self.local_car.valid()
            && self.retry_requested.is_none()
            && !self.reported_death
            && (!net.managed_match()
                || self.authorized_spawn == Some((net.round_id(), net.spawn_generation()))
                    && net.start_allowed())
            && let Some(origin) = self.read_world_origin()
            && let Some(position) = self
                .local_car
                .call("K2_GetActorLocation", &[], "ReturnValue")
                .and_then(|v| v.vec3())
            && let Some(rotation) = self
                .local_car
                .call("K2_GetActorRotation", &[], "ReturnValue")
                .and_then(|v| v.vec3())
        {
            let progress = self.hud.local_progress(self.world).unwrap_or(-1.0);
            NetworkPort::send_local_transform(
                net,
                self.epoch,
                origin,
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
                if net.one_life_match() {
                    capture_player_camera(self.controller)
                } else {
                    None
                },
            );
            self.last_send = Some(now);
        }
        self.status(if self.finish_reported_at.is_some() {
            "Confirming finish…"
        } else if net.managed_match() && net.match_phase() == 2 {
            "Waiting for players to finish loading"
        } else if self.retry_requested.is_some() {
            "Waiting for the server to reset the car"
        } else if self.reported_death {
            if self.one_life_match {
                "Waiting for the server to confirm elimination"
            } else {
                "Waiting for the server to reset the car"
            }
        } else if self.remotes.len()
            > self
                .actors
                .values()
                .filter(|actor| actor.object.valid())
                .count()
        {
            "Loading remote cars"
        } else {
            "Racing"
        });
        if net.managed_match() {
            self.sync_native_stopwatch(net, now);
        }
        Ok(())
    }
}

fn native_stopwatch_start(seconds: i32, fraction: f32, elapsed: f64) -> Option<f32> {
    if seconds < 0 || !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
        return None;
    }
    let start = (f64::from(seconds as f32 + fraction) - elapsed) as f32;
    // Neodash reserves -1 as its uninitialized stopwatch value.
    (start.is_finite() && start != -1.0).then_some(start)
}

#[cfg(test)]
#[path = "../../tests/unit/game/entity_manager.rs"]
mod tests;
