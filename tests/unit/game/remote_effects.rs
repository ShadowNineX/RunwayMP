use super::{effect_location, sound_volume};

#[test]
fn converts_absolute_remote_position_to_current_world_space() {
    assert_eq!(
        effect_location([12_300.5, -6_700.25, 900.0], [12_000, -7_000, 100]),
        Some([300.5, 299.75, 800.0])
    );
}

#[test]
fn rejects_invalid_or_unreasonably_distant_effects() {
    assert!(effect_location([f64::NAN, 0.0, 0.0], [0; 3]).is_none());
    assert!(effect_location([10_000_001.0, 0.0, 0.0], [0; 3]).is_none());
}

#[test]
fn unattenuated_sound_is_limited_and_fades_from_the_camera() {
    assert_eq!(sound_volume([0.0; 3], Some([0.0; 3])), Some(1.0));
    assert_eq!(sound_volume([3_000.0, 0.0, 0.0], Some([0.0; 3])), Some(0.5));
    assert!(sound_volume([6_000.0, 0.0, 0.0], Some([0.0; 3])).is_none());
    assert!(sound_volume([0.0; 3], None).is_none());
}
