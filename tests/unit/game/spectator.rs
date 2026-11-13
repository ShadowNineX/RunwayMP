use super::*;
use crate::unreal::Object;

#[test]
fn empty_candidate_list_has_no_target() {
    assert!(usable_targets(&[]).is_empty());
}

#[test]
fn zero_handle_is_not_a_spectator_target() {
    let targets = [SpectatorTarget {
        player_id: 4,
        actor: Object::default(),
        position: [0.0; 3],
        yaw: 0.0,
        camera: None,
    }];
    assert!(usable_targets(&targets).is_empty());
}

#[test]
fn chase_and_orbit_views_are_outside_and_above_the_car() {
    let target = SpectatorTarget {
        player_id: 1,
        actor: Object::default(),
        position: [100.0, 200.0, 300.0],
        yaw: 0.0,
        camera: None,
    };
    let chase = orbit_view(target, 0.0, 0.0);
    let side = orbit_view(target, 90.0, 0.0);
    assert!(chase.location.x < -680.0 && chase.location.z > 450.0);
    assert!((side.location.x - 100.0).abs() < 0.01 && side.location.y < -580.0);
}

#[test]
fn cycling_wraps_and_a_missing_target_selects_first() {
    let targets = [2, 5, 8].map(|player_id| SpectatorTarget {
        player_id,
        actor: Object::default(),
        position: [0.0; 3],
        yaw: 0.0,
        camera: None,
    });
    assert_eq!(target_index(&targets, Some(5), false), Some(1));
    assert_eq!(target_index(&targets, Some(5), true), Some(2));
    assert_eq!(target_index(&targets, Some(8), true), Some(0));
    assert_eq!(target_index(&targets, Some(3), true), Some(0));
    assert_eq!(target_index(&[], Some(3), true), None);
}
