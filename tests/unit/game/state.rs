use super::*;

#[test]
fn sequence_acceptance_handles_wrap_and_rejects_old_packets() {
    let packet = RemotePacket {
        sequence: 0,
        ..sample_packet()
    };
    assert!(packet.is_newer_than(u32::MAX));
    let old = RemotePacket {
        sequence: 7,
        ..sample_packet()
    };
    assert!(!old.is_newer_than(8));
}

#[test]
fn anchor_requires_position_and_all_wrapped_rotations() {
    let expected = Anchor::default();
    assert!(
        Anchor {
            position: Vec3 {
                x: 499.9,
                ..Vec3::default()
            },
            rotation: Vec3 {
                y: 350.0,
                ..Vec3::default()
            }
        }
        .matches(&expected)
    );
    assert!(
        !Anchor {
            position: Vec3 {
                x: 500.1,
                ..Vec3::default()
            },
            ..Anchor::default()
        }
        .matches(&expected)
    );
    assert!(
        !Anchor {
            rotation: Vec3 {
                y: -180.0,
                ..Vec3::default()
            },
            ..Anchor::default()
        }
        .matches(&expected)
    );
    assert!(
        !Anchor {
            rotation: Vec3 {
                z: 15.1,
                ..Vec3::default()
            },
            ..Anchor::default()
        }
        .matches(&expected)
    );
}

fn sample_packet() -> RemotePacket {
    RemotePacket {
        player_id: 1,
        sequence: 1,
        map_epoch: 1,
        origin: [0; 3],
        pose: Pose::default(),
        animation: Animation::default(),
        round_id: 1,
        spawn_generation: 1,
    }
}
