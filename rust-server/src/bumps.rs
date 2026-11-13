//! Server-issued car-contact impulses. Clients never request an impulse.

use runwaymp_protocol::{CAR_BUMPS_ENABLED, CarBumpPacket};
use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

pub const CAR_BUMP_RADIUS_CM: f32 = 160.0;
pub const CAR_BUMP_VERTICAL_CM: f64 = 180.0;
pub const CAR_BUMP_MAX_DELTA_CMPS: f32 = 300.0;
pub const CAR_BUMP_RATE_CMPS: f32 = 1_200.0;
pub const CAR_BUMP_COOLDOWN: Duration = Duration::from_millis(150);
pub const CAR_BUMP_SAMPLE_FRESH: Duration = Duration::from_millis(200);

#[derive(Clone, Debug)]
pub struct BumpPlayer {
    pub map_epoch: u32,
    pub world: [f64; 3],
    pub has_transform: bool,
    pub has_previous: bool,
    pub coherent: bool,
    pub animation_flags: u8,
    pub eligible_at: Instant,
    pub last_seen: Instant,
    window_at: Option<Instant>,
    window_cmps: f32,
}

impl BumpPlayer {
    pub fn validated(map_epoch: u32, world: [f64; 3], now: Instant) -> Self {
        Self {
            map_epoch,
            world,
            has_transform: true,
            has_previous: true,
            coherent: true,
            animation_flags: 17,
            // Go's `now.After(BumpEligibleAt)` check is strict. Keep this
            // constructor immediately usable while preserving that boundary.
            eligible_at: now.checked_sub(Duration::from_nanos(1)).unwrap_or(now),
            last_seen: now,
            window_at: None,
            window_cmps: 0.0,
        }
    }
    pub fn collision_eligible(&self, epoch: u32, now: Instant) -> bool {
        self.has_transform
            && self.has_previous
            && self.coherent
            && self.map_epoch == epoch
            && self.animation_flags & 17 == 17
            && now > self.eligible_at
            && now.saturating_duration_since(self.last_seen) <= CAR_BUMP_SAMPLE_FRESH
    }
    fn available_impulse(&mut self, now: Instant) -> f32 {
        if self
            .window_at
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        {
            self.window_at = Some(now);
            self.window_cmps = 0.0;
        }
        (CAR_BUMP_RATE_CMPS - self.window_cmps).max(0.0)
    }
    fn charge(&mut self, amount: f32, now: Instant) {
        self.available_impulse(now);
        self.window_cmps += amount;
    }
}

/// Converts the split origin/relative transform carried on the wire into a
/// stable world-space contact point.
pub fn world_position(origin: [i32; 3], position: [f32; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| f64::from(origin[axis]) + f64::from(position[axis]))
}

pub fn distance3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [dx, dy, dz] = std::array::from_fn(|axis| a[axis] - b[axis]);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[derive(Clone, Debug, PartialEq)]
pub struct BumpImpulse {
    pub player_id: u32,
    pub packet: CarBumpPacket,
}

#[derive(Debug)]
pub struct BumpSolver {
    rules: u8,
    map_epoch: u32,
    map_started: Instant,
    pair_last_contact: HashMap<(u32, u32), Instant>,
    next_event: u32,
}

impl BumpSolver {
    pub fn new(rules: u8, map_epoch: u32, map_started: Instant) -> Self {
        Self {
            rules,
            map_epoch,
            map_started,
            pair_last_contact: HashMap::new(),
            next_event: 0,
        }
    }
    pub fn set_rules(&mut self, rules: u8) {
        self.rules = rules;
    }
    pub fn set_epoch(&mut self, epoch: u32, started: Instant) {
        self.map_epoch = epoch;
        self.map_started = started;
        self.pair_last_contact.clear();
    }
    pub fn forget_player(&mut self, id: u32) {
        self.pair_last_contact
            .retain(|&(a, b), _| a != id && b != id);
    }
    pub fn collision_eligible(
        &self,
        player: Option<&BumpPlayer>,
        epoch: u32,
        now: Instant,
    ) -> bool {
        self.rules & CAR_BUMPS_ENABLED != 0
            && epoch == self.map_epoch
            && player.is_some_and(|p| p.collision_eligible(epoch, now))
    }

    pub fn find_bumps(
        &mut self,
        player_id: u32,
        players: &mut BTreeMap<u32, BumpPlayer>,
        now: Instant,
    ) -> Vec<BumpImpulse> {
        if !self.collision_eligible(players.get(&player_id), self.map_epoch, now) {
            return Vec::new();
        }
        let candidates = players
            .keys()
            .copied()
            .filter(|other| *other != player_id)
            .collect::<Vec<_>>();
        let mut result = Vec::with_capacity(2);
        for other_id in candidates {
            let Some(mut first) = players.get(&player_id).cloned() else {
                continue;
            };
            let Some(mut second) = players.get(&other_id).cloned() else {
                continue;
            };
            if !self.collision_eligible(Some(&second), self.map_epoch, now) {
                continue;
            }
            let pair = ordered_pair(player_id, other_id);
            if self
                .pair_last_contact
                .get(&pair)
                .is_some_and(|at| now.saturating_duration_since(*at) < CAR_BUMP_COOLDOWN)
            {
                continue;
            }
            let mut dx = first.world[0] - second.world[0];
            let mut dy = first.world[1] - second.world[1];
            let mut horizontal = (dx * dx + dy * dy).sqrt();
            if horizontal >= f64::from(CAR_BUMP_RADIUS_CM * 2.0)
                || (first.world[2] - second.world[2]).abs() > CAR_BUMP_VERTICAL_CM
            {
                continue;
            }
            if horizontal < 1.0 {
                dx = 1.0;
                dy = 0.0;
                horizontal = 1.0;
            }
            let wanted = (f64::from(CAR_BUMP_RADIUS_CM * 2.0) - horizontal)
                .clamp(25.0, f64::from(CAR_BUMP_MAX_DELTA_CMPS)) as f32;
            let amount = wanted
                .min(first.available_impulse(now))
                .min(second.available_impulse(now));
            if amount <= 0.0 {
                continue;
            }
            players
                .get_mut(&player_id)
                .expect("candidate remains present")
                .charge(amount, now);
            players
                .get_mut(&other_id)
                .expect("candidate remains present")
                .charge(amount, now);
            self.pair_last_contact.insert(pair, now);
            let velocity = [
                (dx / horizontal) as f32 * amount,
                (dy / horizontal) as f32 * amount,
                0.0,
            ];
            result.push(BumpImpulse {
                player_id,
                packet: self.packet(now, velocity),
            });
            result.push(BumpImpulse {
                player_id: other_id,
                packet: self.packet(now, [-velocity[0], -velocity[1], 0.0]),
            });
        }
        result
    }
    fn packet(&mut self, now: Instant, delta_velocity: [f32; 3]) -> CarBumpPacket {
        self.next_event = self.next_event.wrapping_add(1).max(1);
        CarBumpPacket {
            map_epoch: self.map_epoch,
            event_sequence: self.next_event,
            issued_ms: now.saturating_duration_since(self.map_started).as_millis() as u64,
            delta_velocity,
        }
    }
}
fn ordered_pair(a: u32, b: u32) -> (u32, u32) {
    if a < b { (a, b) } else { (b, a) }
}
