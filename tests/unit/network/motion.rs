use super::*;

#[test]
fn render_frames_advance_between_snapshots_without_new_packets() {
    let mut motion = RemoteMotion::default();
    let mut packet = PlayerPacket::default();
    motion.push(&packet, 1.0);
    packet.pos_x = 100.0;
    motion.push(&packet, 1.1);
    for (time, expected) in [(1.11, 10.0), (1.13, 30.0), (1.17, 70.0)] {
        assert!((motion.sample(time).position[0] - expected).abs() < 0.001);
    }
    // Packet loss holds the latest authoritative pose instead of predicting
    // an unbounded position that could enable remote collision in the wrong place.
    assert_eq!(motion.sample(1.4).position[0], 100.0);
    assert_eq!(motion.sample(2.0).position[0], 100.0);
}

#[test]
fn interpolation_uses_actual_jittered_intervals_and_short_rotation_arcs() {
    let mut motion = RemoteMotion::default();
    let mut packet = PlayerPacket {
        pitch: 170.0,
        yaw: -170.0,
        roll: 350.0,
        ..PlayerPacket::default()
    };
    motion.push(&packet, 1.0);
    packet.pos_x = 30.0;
    packet.pos_y = 60.0;
    packet.pos_z = 90.0;
    packet.pitch = -170.0;
    packet.yaw = 170.0;
    packet.roll = 10.0;
    motion.push(&packet, 1.15);
    let middle = motion.sample(1.175);
    for (got, expected) in middle.position.into_iter().zip([15.0, 30.0, 45.0]) {
        assert!((got - expected).abs() < 0.001);
    }
    for (got, expected) in middle.rotation.into_iter().zip([180.0, -180.0, 360.0]) {
        assert!((got - expected).abs() < 0.001);
    }
}

#[test]
fn map_round_or_spawn_change_never_blends_previous_life() {
    for identity in 0..3 {
        let mut motion = RemoteMotion::default();
        let mut packet = PlayerPacket {
            map_epoch: 1,
            round_id: 1,
            spawn_generation: 1,
            pos_x: 100.0,
            ..PlayerPacket::default()
        };
        motion.push(&packet, 1.0);
        packet.pos_x = 200.0;
        motion.push(&packet, 1.1);
        match identity {
            0 => packet.map_epoch += 1,
            1 => packet.round_id += 1,
            _ => packet.spawn_generation += 1,
        }
        packet.pos_x = 50.0; // Small reset: below the distance discontinuity threshold.
        motion.push(&packet, 1.15);
        assert_eq!(motion.sample(1.175).position[0], 50.0);
        packet.pos_x = 150.0;
        motion.push(&packet, 1.25);
        assert!((motion.sample(1.3).position[0] - 100.0).abs() < 0.001);
    }
}

#[test]
fn interpolates() {
    let mut m = RemoteMotion::default();
    let mut p = PlayerPacket {
        pos_x: 100.,
        yaw: 179.,
        ..Default::default()
    };
    m.push(&p, 1.);
    p.pos_x = 200.;
    p.yaw = -179.;
    m.push(&p, 1.1);
    let got = m.sample(1.15);
    assert!((got.position[0] - 150.).abs() < 0.01);
    assert!((got.rotation[1] - 180.).abs() < 0.01);
}

#[test]
fn spectator_camera_uses_the_car_timeline_across_world_origin_changes() {
    use crate::protocol::{CameraPose, Rot, Vec3};
    let mut motion = RemoteMotion::default();
    let mut packet = PlayerPacket {
        origin_x: 1_000_000,
        spawn_generation: 1,
        camera: Some(CameraPose {
            location: Vec3 {
                x: -800.0,
                y: 0.0,
                z: 150.0,
            },
            rotation: Rot {
                pitch: -8.0,
                yaw: 179.0,
                roll: 0.0,
            },
            fov: 90.0,
        }),
        ..Default::default()
    };
    motion.push(&packet, 1.0);
    packet.origin_x += 100;
    packet.camera.as_mut().unwrap().rotation.yaw = -179.0;
    packet.camera.as_mut().unwrap().fov = 110.0;
    motion.push(&packet, 1.1);
    let middle = motion.sample(1.15);
    assert!((middle.position[0] - 1_000_050.0).abs() < 0.01);
    let camera = middle.camera.unwrap();
    assert!((camera.position[0] - 999_250.0).abs() < 0.01);
    assert!((camera.rotation[1] - 180.0).abs() < 0.01);
    assert!((camera.fov - 100.0).abs() < 0.01);

    packet.camera.as_mut().unwrap().rotation.yaw = 0.0;
    motion.push(&packet, 1.2);
    assert_eq!(motion.sample(1.25).camera.unwrap().rotation[1], -179.0);
    assert_eq!(motion.sample(1.31).camera.unwrap().rotation[1], 0.0);

    packet.spawn_generation += 1;
    packet.camera = None;
    motion.push(&packet, 1.3);
    assert!(motion.sample(1.3).camera.is_none());
}
#[test]
fn animation_origin_rebase_and_discontinuities_follow_body_history() {
    let mut motion = RemoteMotion::default();
    let mut p = PlayerPacket {
        animation: VehicleAnimation {
            flags: 1,
            wheel_spin: [350., 0., 0., 0.],
            wheel_z: [0., 0., 0., 0., 2.],
            wheel_steer: 179.,
            ..Default::default()
        },
        pos_x: 100.,
        yaw: 179.,
        progress: 0.2,
        ..Default::default()
    };
    motion.push(&p, 1.0);
    p.pos_x = 200.;
    p.yaw = -179.;
    p.progress = 0.4;
    p.animation.flags = 5;
    p.animation.wheel_spin[0] = 10.;
    p.animation.wheel_z[0] = 8.;
    p.animation.wheel_z[4] = 6.;
    p.animation.wheel_steer = -179.;
    motion.push(&p, 1.1);
    let mid = motion.sample(1.15);
    assert!((mid.position[0] - 150.).abs() < 0.001 && (mid.progress - 0.3).abs() < 0.001);
    assert!(
        (mid.animation.wheel_spin[0] - 360.).abs() < 0.001
            && (mid.animation.wheel_z[4] - 4.).abs() < 0.001
    );
    assert_eq!(mid.animation.flags, 1);
    p.origin_x = 100000;
    p.pos_x = -99700.;
    motion.push(&p, 1.2);
    assert!((motion.sample(1.25).position[0] - 250.).abs() < 0.001);
    p.pos_x = -90000.;
    motion.push(&p, 10.3);
    assert!((motion.sample(1.31).position[0] - 10000.).abs() < 0.001);
    p.pos_x = -89900.;
    motion.push(&p, 10.3);
    assert!((motion.sample(1.31).position[0] - 10100.).abs() < 0.001);
    p.pos_x = -89800.;
    motion.push(&p, 2.0);
    assert!((motion.sample(2.01).position[0] - 10200.).abs() < 0.001);
}
