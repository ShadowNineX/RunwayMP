use runwaymp_protocol::{CameraPose, ClientTransformPacket, Rot, Vec3};
use runwaymp_server::movement::{MovementAuthority, MovementOutcome};

const NOW: u64 = 100_000;

fn fixture() -> (MovementAuthority, ClientTransformPacket) {
    let mut authority = MovementAuthority::new();
    authority.add_player(1);
    authority.set_active_map(1);
    let packet = ClientTransformPacket {
        sequence: 1,
        map_epoch: 1,
        progress: 0.5,
        ..Default::default()
    };
    assert!(matches!(
        authority.apply(1, packet, NOW),
        MovementOutcome::Accepted { .. }
    ));
    (authority, packet)
}

#[test]
fn movement_envelope_and_same_timestamp_budget() {
    let (mut authority, mut packet) = fixture();
    packet.sequence += 1;
    packet.pos_x = 11_750.0;
    assert!(matches!(
        authority.apply(1, packet, NOW + 100),
        MovementOutcome::Accepted { .. }
    ));

    let (mut authority, mut packet) = fixture();
    for step in 1..=5 {
        packet.sequence += 1;
        packet.pos_x = (step * 1_000) as f32;
        let outcome = authority.apply(1, packet, NOW);
        assert_eq!(
            matches!(outcome, MovementOutcome::Accepted { .. }),
            step != 5
        );
    }
    let pose = authority.pose(1).unwrap();
    assert_eq!(pose.packet.pos_x, 4_000.0);
    assert_eq!(pose.received_ms, NOW);
}

#[test]
fn rejects_teleport_without_changing_authoritative_pose() {
    let (mut authority, mut packet) = fixture();
    packet.sequence += 1;
    packet.pos_x = 100_000.0;
    let MovementOutcome::Rejected { correction } = authority.apply(1, packet, NOW + 1) else {
        panic!("teleport should reject")
    };
    assert_eq!(correction.unwrap().pos_x, 0.0);
    assert_eq!(authority.pose(1).unwrap().packet.pos_x, 0.0);
}

#[test]
fn rebase_uses_wide_world_coordinates() {
    let (mut authority, mut packet) = fixture();
    packet.sequence += 1;
    packet.origin_x = 1_000_000;
    packet.origin_y = -1_000_000;
    packet.origin_z = 1_000_000;
    packet.pos_x = -1_000_000.0;
    packet.pos_y = 1_000_000.0;
    packet.pos_z = -1_000_000.0;
    assert!(matches!(
        authority.apply(1, packet, NOW),
        MovementOutcome::Accepted { .. }
    ));
    assert_eq!(authority.pose(1).unwrap().world, [0.0; 3]);
}

#[test]
fn stale_generation_and_map_reports_are_ignored() {
    let (mut authority, mut packet) = fixture();
    assert!(matches!(
        authority.apply(1, packet, NOW),
        MovementOutcome::Ignored
    ));
    packet.sequence = 2;
    packet.map_epoch = 2;
    assert!(matches!(
        authority.apply(1, packet, NOW),
        MovementOutcome::Ignored
    ));
    authority.set_active_map(2);
    packet.sequence = u32::MAX;
    assert!(matches!(
        authority.apply(1, packet, NOW),
        MovementOutcome::Accepted { .. }
    ));
    packet.sequence = 0;
    assert!(matches!(
        authority.apply(1, packet, NOW),
        MovementOutcome::Accepted { .. }
    ));
}

#[test]
fn progress_and_correction_are_bounded() {
    let (mut authority, mut packet) = fixture();
    packet.sequence += 1;
    packet.progress = 1.0;
    assert!(matches!(
        authority.apply(1, packet, NOW + 3_600_000),
        MovementOutcome::Rejected { .. }
    ));
    assert!(authority.correction(1, 1, NOW + 3_600_000).is_none());
    assert!(authority.correction(1, 1, NOW + 3_600_250).is_some());
}

#[test]
fn packet_and_control_rate_budgets_are_separate() {
    let (mut authority, _) = fixture();
    for _ in 0..20 {
        assert!(authority.allow_packet(1, true, NOW));
    }
    assert!(!authority.allow_packet(1, true, NOW));
    assert!(authority.allow_packet(1, false, NOW));
    assert!(authority.allow_packet(1, true, NOW + 200));
}

#[test]
fn finish_requires_recent_matching_authoritative_pose() {
    let (mut authority, mut packet) = fixture();
    packet.round_id = 8;
    packet.spawn_generation = 3;
    packet.sequence += 1;
    packet.pos_x = 10.0;
    assert!(matches!(
        authority.apply(1, packet, NOW + 10),
        MovementOutcome::Accepted { .. }
    ));
    assert!(authority.finish_pose_valid(1, 1, 8, 3, ([0.0; 3], [20.0; 3]), NOW + 2_010));
    assert!(!authority.finish_pose_valid(1, 1, 8, 4, ([0.0; 3], [20.0; 3]), NOW + 2_010));
    assert!(!authority.finish_pose_valid(1, 1, 8, 3, ([0.0; 3], [20.0; 3]), NOW + 2_011));
}

#[test]
fn spawn_is_not_finish_proof_until_movement_arrives() {
    let mut authority = MovementAuthority::new();
    authority.add_player(1);
    authority.set_active_map(1);
    let grant = ClientTransformPacket {
        map_epoch: 1,
        round_id: 8,
        spawn_generation: 3,
        ..Default::default()
    };
    assert!(authority.seed_spawn(1, grant, NOW));
    assert!(!authority.finish_pose_valid(1, 1, 8, 3, ([-1.0; 3], [1.0; 3]), NOW));
    let movement = ClientTransformPacket {
        sequence: 1,
        progress: 0.0,
        ..grant
    };
    assert!(matches!(
        authority.apply(1, movement, NOW),
        MovementOutcome::Accepted { .. }
    ));
    assert!(authority.finish_pose_valid(1, 1, 8, 3, ([-1.0; 3], [1.0; 3]), NOW));
}

#[test]
fn invalid_camera_sample_cannot_change_driving_authority() {
    let (mut authority, mut packet) = fixture();
    packet.sequence += 1;
    packet.pos_x = 10.0;
    packet.camera = Some(CameraPose {
        location: Vec3 {
            x: f32::NAN,
            y: 0.0,
            z: 0.0,
        },
        rotation: Rot::default(),
        fov: 90.0,
    });
    assert!(matches!(
        authority.apply(1, packet, NOW + 10),
        MovementOutcome::Ignored
    ));
    assert_eq!(authority.pose(1).unwrap().packet.pos_x, 0.0);

    packet.sequence += 1;
    packet.camera = Some(CameraPose {
        location: Vec3 {
            x: 60_000.0,
            y: 0.0,
            z: 0.0,
        },
        rotation: Rot::default(),
        fov: 180.0,
    });
    assert!(matches!(
        authority.apply(1, packet, NOW + 20),
        MovementOutcome::Ignored
    ));
    assert_eq!(authority.pose(1).unwrap().packet.pos_x, 0.0);
}
