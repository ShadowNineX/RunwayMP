use super::*;
#[test]
fn spawn_overlap_and_teleport_never_make_a_kinematic_wall() {
    let mut contact = RemoteContact::default();
    let local = [0.; 3];
    let far = [1000., 0., 0.];
    assert!(!contact.update(far, local, 0., true));
    for i in 1..=10 {
        contact.update(far, local, i as f64 * 0.1, true);
    }
    assert!(contact.update([300., 0., 0.], local, 1.1, true));
    assert!(!contact.update([100., 0., 0.], local, 1.2, false));
    for i in 13..=24 {
        assert!(!contact.update([100., 0., 0.], local, i as f64 * 0.1, true));
    }
    assert!(contact.update(far, local, 2.5, true));
    assert!(!contact.update([10000., 0., 0.], local, 2.6, true));
}
#[test]
fn initial_positive_session_time_still_requires_warmup() {
    let mut contact = RemoteContact::default();
    let local = [0.; 3];
    assert!(!contact.update([1000., 0., 0.], local, 42., true));
    for i in 1..=8 {
        assert!(!contact.update([1000., 0., 0.], local, 42. + i as f64 * 0.1, true));
    }
    assert!(contact.update([1000., 0., 0.], local, 42.9, true));
}
