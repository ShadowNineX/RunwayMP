#![allow(clippy::too_many_arguments)]

use crate::protocol::VehicleAnimation;

pub const MAX_LOCAL_POSITION_CM: f32 = 100_000_000.0;
pub const MAX_ABSOLUTE_POSITION_CM: f64 = 2_200_000_000.0;
pub const MAX_ANGLE_DEGREES: f32 = 360_000.0;
pub const VEHICLE_ANIMATION_FLAGS: u32 = 0x1f;

pub fn valid_transform_component(origin: i32, local: f32, angle: f32) -> bool {
    local.is_finite()
        && angle.is_finite()
        && local.abs() <= MAX_LOCAL_POSITION_CM
        && angle.abs() <= MAX_ANGLE_DEGREES
        && (origin as f64 + local as f64).abs() <= MAX_ABSOLUTE_POSITION_CM
}
pub fn valid_transform(
    ox: i32,
    oy: i32,
    oz: i32,
    x: f32,
    y: f32,
    z: f32,
    pitch: f32,
    yaw: f32,
    roll: f32,
) -> bool {
    valid_transform_component(ox, x, pitch)
        && valid_transform_component(oy, y, yaw)
        && valid_transform_component(oz, z, roll)
}
pub fn valid_vehicle_animation(a: &VehicleAnimation) -> bool {
    a.wheel_z.iter().all(|v| v.is_finite() && v.abs() <= 1000.)
        && a.wheel_spin
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 360.)
        && a.wheel_hover
            .iter()
            .all(|v| v.is_finite() && *v >= 0. && *v <= 1.)
        && a.wheel_steer.is_finite()
        && a.wheel_steer.abs() <= 360.
        && a.drift_lift.is_finite()
        && a.drift_lift.abs() <= 1000.
        && a.drift_bounce.is_finite()
        && a.drift_bounce.abs() <= 1000.
        && a.body_roll.is_finite()
        && a.body_roll.abs() <= 360.
        && a.body_pitch.is_finite()
        && a.body_pitch.abs() <= 360.
        && a.flags & !VEHICLE_ANIMATION_FLAGS == 0
}
pub fn valid_appearance(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && s.chars().all(|c| !c.is_control())
}
pub(crate) fn valid_player_name_with_empty(s: &str, allow_empty: bool) -> bool {
    if s.is_empty() {
        return allow_empty;
    }
    s.len() <= 32 && !s.chars().any(|c| c.is_control()) && s.chars().any(|c| !c.is_whitespace())
}
pub fn valid_player_name(s: &str) -> bool {
    valid_player_name_with_empty(s, false)
}
pub fn valid_map_id(s: &str) -> bool {
    s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'/' | b'-'))
}
pub fn validate_endpoint(address: &str, port: u16) -> Result<(), String> {
    if port == 0 {
        return Err("Port must be between 1 and 65535.".into());
    }
    if address == "localhost" || address.parse::<std::net::Ipv4Addr>().is_ok() {
        Ok(())
    } else {
        Err("Enter an IPv4 address (for example 192.168.1.20), or localhost.".into())
    }
}
pub fn is_newer_sequence(sequence: u32, previous: u32) -> bool {
    (sequence.wrapping_sub(previous) as i32) > 0
}
#[cfg(test)]
#[path = "../../tests/unit/network/validation.rs"]
mod tests;
