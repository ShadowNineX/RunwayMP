//! Pure motion helpers shared by the game-thread coordinator and its tests.

/// Interpolates a UE rotator component over the shortest path.
pub fn interpolate_angle(from: f32, to: f32, alpha: f32) -> f32 {
    let alpha = alpha.clamp(0.0, 1.0);
    from + (to - from + 180.0).rem_euclid(360.0) * alpha - 180.0 * alpha
}

/// The triangle wave used by Neodash pistons and moving beam traps.
pub fn piston_phase(seconds: f64, speed: f64, offset: f64) -> f64 {
    if !seconds.is_finite() || !speed.is_finite() || !offset.is_finite() || speed <= 0.0 {
        return f64::NAN;
    }
    let phase = (seconds * speed + offset).rem_euclid(2.0);
    if phase <= 1.0 { phase } else { 2.0 - phase }
}

/// The native rotor graph uses a wrapped linear phase rather than a triangle.
pub fn rotor_phase(seconds: f64, speed: f64, offset: f64) -> f64 {
    if !seconds.is_finite() || !speed.is_finite() || !offset.is_finite() || speed <= 0.0 {
        return f64::NAN;
    }
    (seconds * speed + offset).rem_euclid(1.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MotionPhase {
    Piston(f32),
    Rotor(f32),
    BeamTrap { alpha: f32, keep_native: bool },
    SpinDecor { added_roll: f32 },
}

#[cfg(test)]
#[path = "../../tests/unit/game/math.rs"]
mod tests;
