//! Serializable gameplay state.  No Unreal object access belongs here.

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
    pub fn distance(self, other: Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        let dz = self.z - other.z;
        (dx * dx + dy * dy + dz * dz).sqrt()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    pub position: Vec3,
    pub rotation: Vec3,
    pub progress: f32,
}

impl Pose {
    pub fn finite(self) -> bool {
        self.position.finite() && self.rotation.finite() && self.progress.is_finite()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Animation {
    pub wheel_z: [f32; 5],
    pub wheel_spin: [f32; 4],
    pub wheel_hover: [f32; 4],
    pub wheel_steer: f32,
    pub drift_lift: f32,
    pub drift_bounce: f32,
    pub body_roll: f32,
    pub body_pitch: f32,
    pub flags: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemotePacket {
    pub player_id: u32,
    pub sequence: u32,
    pub map_epoch: u32,
    pub origin: [i32; 3],
    pub pose: Pose,
    pub animation: Animation,
    pub round_id: u32,
    pub spawn_generation: u32,
}

impl RemotePacket {
    pub fn is_usable_for(&self, epoch: u32) -> bool {
        self.map_epoch == epoch && self.pose.finite()
    }
    pub fn is_newer_than(&self, prior: u32) -> bool {
        (self.sequence.wrapping_sub(prior) as i32) > 0
    }
    pub fn absolute_position(&self) -> Vec3 {
        Vec3 {
            x: (f64::from(self.origin[0]) + f64::from(self.pose.position.x)) as f32,
            y: (f64::from(self.origin[1]) + f64::from(self.pose.position.y)) as f32,
            z: (f64::from(self.origin[2]) + f64::from(self.pose.position.z)) as f32,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameStatus {
    pub level_name: String,
    pub status: String,
    pub remote_visible_count: u32,
    pub gameplay_ready: bool,
    pub native_stopwatch_seconds: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleSet {
    pub deleter_enabled: bool,
    pub timer_enabled: bool,
    pub car_bumps_enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Anchor {
    pub position: Vec3,
    pub rotation: Vec3,
}

impl Anchor {
    /// Match the native tolerance: positions are absolute, rotations wrap.
    pub fn matches(&self, expected: &Self) -> bool {
        self.position.finite()
            && self.rotation.finite()
            && expected.position.finite()
            && expected.rotation.finite()
            && self.position.distance(expected.position) <= 500.0
            && angle_error(self.rotation.x, expected.rotation.x) <= 15.0
            && angle_error(self.rotation.y, expected.rotation.y) <= 15.0
            && angle_error(self.rotation.z, expected.rotation.z) <= 15.0
    }
}

fn angle_error(actual: f32, expected: f32) -> f32 {
    ((actual - expected + 180.0).rem_euclid(360.0) - 180.0).abs()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApprovedMap {
    pub id: String,
    pub content_hash: String,
    pub native_id: String,
    pub native_path: String,
    pub custom_content: bool,
    pub local_campaign: bool,
    pub content_verified: bool,
    pub expected_start_present: bool,
    pub expected_start: Option<Anchor>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SpawnGrant {
    pub map_epoch: u32,
    pub round_id: u32,
    pub spawn_generation: u32,
    pub origin: [i32; 3],
    pub pose: Pose,
}

#[cfg(test)]
#[path = "../../tests/unit/game/state.rs"]
mod tests;
