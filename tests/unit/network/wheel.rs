use super::*;
fn wheels(first: [f64; 3]) -> [Wheel; 4] {
    core::array::from_fn(|i| Wheel {
        center: [
            first[0] + i as f64 * 10000.,
            first[1] + if i == 0 { 0. } else { 10000. },
            first[2],
        ],
        radius: 10.,
    })
}
#[test]
fn swept_tunnel_is_detected_and_capped() {
    let mut e = WheelContactEstimator::default();
    e.update(
        wheels([0., 0., 0.]),
        wheels([100., 0., 0.]),
        [2000., 0., 0.],
        0.,
        true,
    );
    let r = e.update(
        wheels([200., 0., 0.]),
        wheels([-100., 0., 0.]),
        [2000., 0., 0.],
        0.1,
        true,
    );
    assert!(r.valid_contact);
    assert!((r.delta_velocity[0] + 300.).abs() < 0.1);
}
#[test]
fn invalid_shape_or_stall_resets_warmup() {
    let mut e = WheelContactEstimator::default();
    e.update(
        wheels([0., 0., 0.]),
        wheels([50., 0., 0.]),
        [100., 0., 0.],
        0.,
        true,
    );
    assert!(
        !e.update(
            wheels([10., 0., 0.]),
            wheels([20., 0., 0.]),
            [100., 0., 0.],
            0.5,
            true
        )
        .valid_contact
    );
    assert!(
        !e.update(
            wheels([10., 0., 0.]),
            wheels([20., 0., 0.]),
            [100., 0., 0.],
            0.6,
            true
        )
        .valid_contact
    );
}
#[test]
fn legacy_contact_guards_cover_misses_overlap_and_reset() {
    let mut estimator = WheelContactEstimator::default();
    // A lateral miss, a tangent, and a vertical miss never make an impulse.
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([100., 21., 0.]),
        [1000., 0., 0.],
        0.,
        true,
    );
    assert!(
        !estimator
            .update(
                wheels([100., 0., 0.]),
                wheels([0., 21., 0.]),
                [1000., 0., 0.],
                0.1,
                true
            )
            .valid_contact
    );
    estimator.reset();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([100., 20., 0.]),
        [1000., 0., 0.],
        0.,
        true,
    );
    assert!(
        !estimator
            .update(
                wheels([100., 0., 0.]),
                wheels([0., 20., 0.]),
                [1000., 0., 0.],
                0.1,
                true
            )
            .valid_contact
    );
    estimator.reset();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([100., 0., 21.]),
        [1000., 0., 0.],
        0.,
        true,
    );
    assert!(
        !estimator
            .update(
                wheels([100., 0., 0.]),
                wheels([0., 0., 21.]),
                [1000., 0., 0.],
                0.1,
                true
            )
            .valid_contact
    );
    // Spawn overlap remains guarded until separation, including coincident centers.
    estimator.reset();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([0., 0., 0.]),
        [0., 0., 0.],
        2.,
        true,
    );
    assert!(
        !estimator
            .update(
                wheels([0., 0., 0.]),
                wheels([5., 0., 0.]),
                [100., 0., 0.],
                2.1,
                true
            )
            .valid_contact
    );
    // Disabled/contact-radius/stalled samples all reset and demand a new warmup.
    estimator.reset();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([50., 0., 0.]),
        [100., 0., 0.],
        3.,
        true,
    );
    assert!(
        !estimator
            .update(
                wheels([10., 0., 0.]),
                wheels([20., 0., 0.]),
                [100., 0., 0.],
                3.1,
                false
            )
            .valid_contact
    );
    assert!(
        !estimator
            .update(
                wheels([10., 0., 0.]),
                wheels([20., 0., 0.]),
                [100., 0., 0.],
                3.2,
                true
            )
            .valid_contact
    );
    estimator.reset();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([50., 0., 0.]),
        [100., 0., 0.],
        4.,
        true,
    );
    let mut changed = wheels([20., 0., 0.]);
    changed[0].radius = 15.;
    assert!(
        !estimator
            .update(wheels([10., 0., 0.]), changed, [100., 0., 0.], 4.1, true)
            .valid_contact
    );
    estimator.reset();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([50., 0., 0.]),
        [100., 0., 0.],
        5.,
        true,
    );
    assert!(
        !estimator
            .update(
                wheels([10., 0., 0.]),
                wheels([20., 0., 0.]),
                [100., 0., 0.],
                5.5,
                true
            )
            .valid_contact
    );
}
#[test]
fn persistent_contact_and_second_closing_wheel_are_not_masked() {
    let mut estimator = WheelContactEstimator::default();
    estimator.update(
        wheels([0., 0., 0.]),
        wheels([50., 0., 0.]),
        [170., 0., 0.],
        0.,
        true,
    );
    assert!(
        estimator
            .update(
                wheels([17., 0., 0.]),
                wheels([20., 0., 0.]),
                [170., 0., 0.],
                0.1,
                true
            )
            .valid_contact
    );
    assert!(
        estimator
            .update(
                wheels([18., 0., 0.]),
                wheels([20., 0., 0.]),
                [200., 0., 0.],
                0.2,
                true
            )
            .valid_contact
    );
    let resting = estimator.update(
        wheels([18., 0., 0.]),
        wheels([20., 0., 0.]),
        [0., 0., 0.],
        0.3,
        true,
    );
    assert!(
        resting.valid_contact
            && resting.delta_velocity[0] < 0.
            && resting.delta_velocity[0].abs() <= 60.
    );
    estimator.reset();
    let local = wheels([0., 0., 0.]);
    let mut remote = wheels([50., 0., 0.]);
    let mut velocity = [[100., 0., 0.]; 4];
    estimator.update_with_velocities(local, remote, velocity, 1., true);
    remote[0].center[0] -= 45.;
    remote[1].center[0] -= 35.;
    estimator.update_with_velocities(local, remote, velocity, 1.1, true);
    velocity[0] = [-100., 0., 0.];
    velocity[1] = [100., 0., 0.];
    let second = estimator.update_with_velocities(local, remote, velocity, 1.2, true);
    assert!(second.valid_contact && second.delta_velocity[0] < 0.);
}
