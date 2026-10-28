use super::*;

#[test]
fn piston_phase_is_triangle_and_offset_stable() {
    assert_eq!(piston_phase(0.0, 1.0, 0.0), 0.0);
    assert_eq!(piston_phase(0.5, 1.0, 0.0), 0.5);
    assert_eq!(piston_phase(1.0, 1.0, 0.0), 1.0);
    assert_eq!(piston_phase(1.5, 1.0, 0.0), 0.5);
    assert_eq!(piston_phase(2.0, 1.0, 0.0), 0.0);
    assert_eq!(piston_phase(-0.5, 1.0, 0.0), 0.5);
}

#[test]
fn rotor_phase_wraps_without_reversing() {
    assert!((rotor_phase(1.25, 2.0, 0.0) - 0.5).abs() < f64::EPSILON);
    assert!((rotor_phase(-0.25, 1.0, 0.0) - 0.75).abs() < f64::EPSILON);
}

#[test]
fn angle_interpolation_takes_short_path_across_wrap() {
    let result = interpolate_angle(350.0, 10.0, 0.5).rem_euclid(360.0);
    assert!((result - 0.0).abs() < 0.01, "{result}");
}
