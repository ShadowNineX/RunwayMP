//! Authoritative validation for client vehicle transforms.
//!
//! This module owns no socket or match-loop state.  A transport can use the
//! returned packets directly for relay/correction, while a match runtime keeps
//! ownership of lifecycle and map selection.

use std::collections::HashMap;

use runwaymp_protocol::{
    ClientTransformPacket, PlayerPacket,
    validation::{is_newer_sequence, valid_camera_pose, valid_transform, valid_vehicle_animation},
};

const MOVEMENT_BURST_CM: f64 = 4_250.0;
const MOVEMENT_RATE_CM_PER_SECOND: f64 = 75_000.0;
const MOVEMENT_ELAPSED_CAP_MS: u64 = 500;
const PROGRESS_BURST: f64 = 0.4;
const PROGRESS_RATE_PER_SECOND: f64 = 1.0;
const CORRECTION_COOLDOWN_MS: u64 = 250;

/// A transform's authoritative handling result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MovementOutcome {
    /// The report is malformed for the current match, stale, or from no player.
    Ignored,
    /// The report became the player's authoritative pose and can be relayed.
    Accepted { authoritative: PlayerPacket },
    /// The report violated a movement envelope. The optional correction is
    /// rate-limited and contains the last accepted pose.
    Rejected { correction: Option<PlayerPacket> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AuthoritativePose {
    pub packet: PlayerPacket,
    pub world: [f64; 3],
    pub received_ms: u64,
}

#[derive(Default)]
struct TokenBucket {
    tokens: f64,
    updated_ms: Option<u64>,
}

impl TokenBucket {
    fn allow(&mut self, now_ms: u64, burst: f64, per_second: f64) -> bool {
        match self.updated_ms {
            None => {
                self.tokens = burst;
                self.updated_ms = Some(now_ms);
            }
            Some(updated_ms) if now_ms > updated_ms => {
                let elapsed_seconds = (now_ms - updated_ms) as f64 / 1_000.0;
                self.tokens = (self.tokens + per_second * elapsed_seconds).min(burst);
                self.updated_ms = Some(now_ms);
            }
            Some(_) => {}
        }
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

#[derive(Default)]
struct MovementPlayer {
    packet_rate: TokenBucket,
    control_rate: TokenBucket,
    last_report: Option<u32>,
    movement_credit: f64,
    progress_credit: f64,
    known_progress: Option<f32>,
    pose: Option<AuthoritativePose>,
    has_movement_report: bool,
    last_correction_ms: Option<u64>,
}

/// Shared, single-threaded authoritative movement state.
#[derive(Default)]
pub struct MovementAuthority {
    active_map_epoch: Option<u32>,
    players: HashMap<u32, MovementPlayer>,
}

impl MovementAuthority {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a new map epoch and discards old poses/reports for every player.
    pub fn set_active_map(&mut self, map_epoch: u32) {
        self.active_map_epoch = (map_epoch != 0).then_some(map_epoch);
        for player in self.players.values_mut() {
            player.last_report = None;
            player.movement_credit = 0.0;
            player.progress_credit = 0.0;
            player.known_progress = None;
            player.pose = None;
            player.has_movement_report = false;
            player.last_correction_ms = None;
        }
    }

    pub fn clear_active_map(&mut self) {
        self.active_map_epoch = None;
        self.set_active_map(0);
    }

    pub fn active_map_epoch(&self) -> Option<u32> {
        self.active_map_epoch
    }

    pub fn add_player(&mut self, player_id: u32) {
        self.players.entry(player_id).or_default();
    }

    pub fn remove_player(&mut self, player_id: u32) {
        self.players.remove(&player_id);
    }

    /// Applies the shared packet budget, plus the control-only
    /// budget for reliable fan-out actions.
    pub fn allow_packet(&mut self, player_id: u32, control: bool, now_ms: u64) -> bool {
        let Some(player) = self.players.get_mut(&player_id) else {
            return false;
        };
        player.packet_rate.allow(now_ms, 480.0, 240.0)
            && (!control || player.control_rate.allow(now_ms, 20.0, 5.0))
    }

    pub fn pose(&self, player_id: u32) -> Option<AuthoritativePose> {
        self.players.get(&player_id)?.pose
    }

    #[cfg(feature = "dev-tools")]
    pub fn fresh_report(&self, player_id: u32, now_ms: u64) -> Option<PlayerPacket> {
        let player = self.players.get(&player_id)?;
        let pose = player.pose?;
        (player.has_movement_report && now_ms.saturating_sub(pose.received_ms) <= 750)
            .then_some(pose.packet)
    }

    /// Seeds the current round's server-issued spawn. The pose is useful for
    /// the first movement envelope and correction, but it is not finish proof:
    /// [`Self::finish_pose_valid`] remains false until a client transform is
    /// subsequently accepted.
    pub fn seed_spawn(
        &mut self,
        player_id: u32,
        grant: ClientTransformPacket,
        now_ms: u64,
    ) -> bool {
        let Some(active_epoch) = self.active_map_epoch else {
            return false;
        };
        if grant.map_epoch != active_epoch
            || !valid_transform(
                grant.origin_x,
                grant.origin_y,
                grant.origin_z,
                grant.pos_x,
                grant.pos_y,
                grant.pos_z,
                grant.pitch,
                grant.yaw,
                grant.roll,
            )
        {
            return false;
        }
        let Some(player) = self.players.get_mut(&player_id) else {
            return false;
        };
        let packet = ClientTransformPacket {
            sequence: 0,
            progress: -1.0,
            animation: Default::default(),
            ..grant
        };
        player.last_report = None;
        player.movement_credit = MOVEMENT_BURST_CM;
        player.progress_credit = PROGRESS_BURST;
        player.known_progress = None;
        player.has_movement_report = false;
        player.last_correction_ms = None;
        player.pose = Some(AuthoritativePose {
            packet: PlayerPacket::from_client(player_id, packet),
            world: world_position(&packet),
            received_ms: now_ms,
        });
        true
    }

    pub fn apply(
        &mut self,
        player_id: u32,
        packet: ClientTransformPacket,
        now_ms: u64,
    ) -> MovementOutcome {
        let Some(active_epoch) = self.active_map_epoch else {
            return MovementOutcome::Ignored;
        };
        if packet.map_epoch == 0 || packet.map_epoch != active_epoch || !valid_packet(&packet) {
            return MovementOutcome::Ignored;
        }
        let Some(player) = self.players.get_mut(&player_id) else {
            return MovementOutcome::Ignored;
        };
        if player
            .last_report
            .is_some_and(|previous| !is_newer_sequence(packet.sequence, previous))
        {
            return MovementOutcome::Ignored;
        }
        // Consume the report number before envelope validation. This prevents a
        // rejected packet being replayed with the same sequence later.
        player.last_report = Some(packet.sequence);

        let world = world_position(&packet);
        if let Some(previous) = player.pose {
            if now_ms < previous.received_ms {
                return rejected(player, player_id, active_epoch, now_ms);
            }
            let elapsed_ms = (now_ms - previous.received_ms).min(MOVEMENT_ELAPSED_CAP_MS);
            let elapsed_seconds = elapsed_ms as f64 / 1_000.0;
            let available = player.movement_credit + MOVEMENT_RATE_CM_PER_SECOND * elapsed_seconds;
            let step = distance(world, previous.world);
            if step > available {
                return rejected(player, player_id, active_epoch, now_ms);
            }
            let progress_credit = (player.progress_credit
                + PROGRESS_RATE_PER_SECOND * elapsed_seconds)
                .min(PROGRESS_BURST);
            if let Some(known) = player.known_progress
                && packet.progress >= 0.0
                && (packet.progress - known).abs() as f64 > progress_credit
            {
                return rejected(player, player_id, active_epoch, now_ms);
            }
            player.movement_credit = (available - step).min(MOVEMENT_BURST_CM);
            player.progress_credit = if packet.progress >= 0.0 {
                player.progress_credit = progress_credit;
                progress_credit
                    - player
                        .known_progress
                        .map(|known| (packet.progress - known).abs() as f64)
                        .unwrap_or(0.0)
            } else {
                progress_credit
            };
        } else {
            player.movement_credit = MOVEMENT_BURST_CM;
            player.progress_credit = PROGRESS_BURST;
        }

        if packet.progress >= 0.0 {
            player.known_progress = Some(packet.progress);
        }
        let authoritative = PlayerPacket::from_client(player_id, packet);
        player.pose = Some(AuthoritativePose {
            packet: authoritative,
            world,
            received_ms: now_ms,
        });
        player.has_movement_report = true;
        MovementOutcome::Accepted { authoritative }
    }

    /// Returns the last accepted pose no more often than every 250 ms.
    pub fn correction(
        &mut self,
        player_id: u32,
        requested_epoch: u32,
        now_ms: u64,
    ) -> Option<PlayerPacket> {
        let active_epoch = self.active_map_epoch?;
        let player = self.players.get_mut(&player_id)?;
        correction_packet(player, active_epoch, requested_epoch, now_ms)
    }

    /// Validates that a finish references a recent authoritative pose inside
    /// the supplied finish volume.
    pub fn finish_pose_valid(
        &self,
        player_id: u32,
        map_epoch: u32,
        round_id: u32,
        spawn_generation: u32,
        bounds: ([f64; 3], [f64; 3]),
        now_ms: u64,
    ) -> bool {
        let Some(pose) = self.pose(player_id) else {
            return false;
        };
        let Some(player) = self.players.get(&player_id) else {
            return false;
        };
        let packet = pose.packet;
        player.has_movement_report
            && map_epoch != 0
            && self.active_map_epoch == Some(map_epoch)
            && packet.map_epoch == map_epoch
            && packet.round_id == round_id
            && packet.spawn_generation == spawn_generation
            && now_ms >= pose.received_ms
            && now_ms - pose.received_ms <= 2_000
            && pose
                .world
                .iter()
                .zip(bounds.0.iter().zip(bounds.1.iter()))
                .all(|(value, (min, max))| value >= min && value <= max)
    }
}

fn valid_packet(packet: &ClientTransformPacket) -> bool {
    valid_transform(
        packet.origin_x,
        packet.origin_y,
        packet.origin_z,
        packet.pos_x,
        packet.pos_y,
        packet.pos_z,
        packet.pitch,
        packet.yaw,
        packet.roll,
    ) && (packet.progress == -1.0
        || (packet.progress.is_finite() && (0.0..=1.0).contains(&packet.progress)))
        && valid_vehicle_animation(&packet.animation)
        && packet.camera.is_none_or(|camera| {
            valid_camera_pose(
                &camera,
                [packet.origin_x, packet.origin_y, packet.origin_z],
                [packet.pos_x, packet.pos_y, packet.pos_z],
            )
        })
}

fn world_position(packet: &ClientTransformPacket) -> [f64; 3] {
    [
        packet.origin_x as f64 + packet.pos_x as f64,
        packet.origin_y as f64 + packet.pos_y as f64,
        packet.origin_z as f64 + packet.pos_z as f64,
    ]
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn rejected(
    player: &mut MovementPlayer,
    player_id: u32,
    active_epoch: u32,
    now_ms: u64,
) -> MovementOutcome {
    MovementOutcome::Rejected {
        correction: correction_packet(player, active_epoch, active_epoch, now_ms).map(
            |mut packet| {
                packet.player_id = player_id;
                packet
            },
        ),
    }
}

fn correction_packet(
    player: &mut MovementPlayer,
    active_epoch: u32,
    requested_epoch: u32,
    now_ms: u64,
) -> Option<PlayerPacket> {
    let pose = player.pose?;
    if requested_epoch != active_epoch || pose.packet.map_epoch != active_epoch {
        return None;
    }
    if player
        .last_correction_ms
        .is_some_and(|previous| now_ms < previous || now_ms - previous < CORRECTION_COOLDOWN_MS)
    {
        return None;
    }
    player.last_correction_ms = Some(now_ms);
    Some(pose.packet)
}
