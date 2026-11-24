use super::*;

#[test]
fn custom_round_limit_minutes_are_stable_and_include_no_limit() {
    assert_eq!(CUSTOM_ROUND_LIMIT_MINUTES, [0, 1, 2, 3, 5, 10]);
}

#[test]
fn transform_layout_matches_v12() {
    let p = ClientTransformPacket {
        sequence: 7,
        map_epoch: 9,
        origin_x: -2,
        pos_y: 2.5,
        progress: 0.5,
        animation: VehicleAnimation {
            wheel_z: [1.; 5],
            flags: 3,
            ..Default::default()
        },
        ..Default::default()
    };
    let b = p.encode();
    assert_eq!(b.len(), ClientTransformPacket::SIZE);
    assert_eq!(&b[0..4], b"RWMP");
    assert_eq!(ClientTransformPacket::decode(&b), Some(p));
    assert_eq!(b[56..60], 1f32.to_le_bytes());
}
#[test]
fn rejects_bad_header() {
    let b = vec![0; ClientTransformPacket::SIZE];
    assert!(ClientTransformPacket::decode(&b).is_none());
}
#[test]
fn native_not_ready_is_a_versioned_reliable_match_action() {
    let packet = match_action(PacketType::NativeNotReady, 0x1020_3040, 0x5060_7080)
        .expect("native readiness revocation packet");
    assert_eq!(packet.len(), 20);
    assert_eq!(&packet[..8], b"RWMP\x0c\x19\x14\0");
    assert_eq!(&packet[8..12], &0x1020_3040u32.to_le_bytes());
    assert_eq!(&packet[12..16], &0x5060_7080u32.to_le_bytes());
    assert_eq!(&packet[16..20], &[0; 4]);
}
#[test]
fn transform_v12_golden_offsets_cover_every_wire_field() {
    let p = ClientTransformPacket {
        sequence: 0x1020_3040,
        map_epoch: 0x5060_7080,
        origin_x: -11,
        origin_y: 22,
        origin_z: -33,
        pos_x: 1.25,
        pos_y: -2.5,
        pos_z: 3.75,
        pitch: 4.5,
        yaw: -5.5,
        roll: 6.5,
        progress: 0.875,
        animation: VehicleAnimation {
            wheel_z: [10., 11., 12., 13., 14.],
            wheel_spin: [20., 21., 22., 23.],
            wheel_hover: [0.1, 0.2, 0.3, 0.4],
            wheel_steer: 30.,
            drift_lift: 31.,
            drift_bounce: 32.,
            body_roll: 33.,
            body_pitch: 34.,
            flags: 0x1d,
        },
        round_id: 0x90a0_b0c0,
        spawn_generation: 0xd0e0_f001,
        camera: None,
    };
    let b = p.encode();
    assert_eq!(&b[0..8], &[b'R', b'W', b'M', b'P', 12, 4, 172, 0]);
    assert_eq!(&b[8..16], &[0x40, 0x30, 0x20, 0x10, 0x80, 0x70, 0x60, 0x50]);
    assert_eq!(
        &b[16..28],
        &[-11i32, 22, -33]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>()
    );
    for (offset, value) in [
        (28, 1.25f32),
        (32, -2.5),
        (36, 3.75),
        (40, 4.5),
        (44, -5.5),
        (48, 6.5),
        (52, 0.875),
        (56, 10.),
        (60, 11.),
        (64, 12.),
        (68, 13.),
        (72, 14.),
        (76, 20.),
        (80, 21.),
        (84, 22.),
        (88, 23.),
        (92, 0.1),
        (96, 0.2),
        (100, 0.3),
        (104, 0.4),
        (108, 30.),
        (112, 31.),
        (116, 32.),
        (120, 33.),
        (124, 34.),
    ] {
        assert_eq!(
            &b[offset..offset + 4],
            &value.to_le_bytes(),
            "offset {offset}"
        );
    }
    assert_eq!(
        &b[128..140],
        &[0x1d, 0, 0, 0, 0xc0, 0xb0, 0xa0, 0x90, 1, 0xf0, 0xe0, 0xd0]
    );
}

#[test]
fn spawn_grant_slot_is_bounded_and_rotates_with_the_start() {
    let mut grant = SpawnGrantPacket {
        spawn_slot: 1,
        race_elapsed_ms: 45_321,
        ..SpawnGrantPacket::default()
    };
    assert_eq!(SpawnGrantPacket::decode(&grant.encode()), Some(grant));
    assert_eq!(&grant.encode()[64..68], &45_321_u32.to_le_bytes());
    assert_eq!(spawn_grid_offset(0, 0.0), [0.0, 0.0]);
    assert_eq!(spawn_grid_offset(1, 0.0), [360.0, 155.0]);
    let [x, y] = spawn_grid_offset(1, 90.0);
    assert!((x + 155.0).abs() < 0.01 && (y - 360.0).abs() < 0.01);
    grant.spawn_slot = 8;
    assert!(SpawnGrantPacket::decode(&grant.encode()).is_none());
    grant.spawn_slot = 1;
    grant.dev_teleport = true;
    assert!(SpawnGrantPacket::decode(&grant.encode()).is_none());
}

#[test]
fn remote_crash_round_trips_the_authoritative_pose() {
    let crash = RemoteCrashPacket {
        map_epoch: 11,
        player_id: 7,
        round_id: 13,
        spawn_generation: 17,
        origin_x: -200,
        origin_y: 300,
        origin_z: -400,
        pos_x: 1.25,
        pos_y: -2.5,
        pos_z: 3.75,
        pitch: 4.5,
        yaw: -5.5,
        roll: 6.5,
    };
    let encoded = crash.encode();
    assert_eq!(encoded.len(), RemoteCrashPacket::SIZE);
    assert_eq!(&encoded[..8], &[b'R', b'W', b'M', b'P', 12, 27, 60, 0]);
    assert_eq!(RemoteCrashPacket::decode(&encoded), Some(crash));

    let mut malformed = encoded;
    malformed[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert!(RemoteCrashPacket::decode(&malformed).is_none());
}

#[test]
fn transform_camera_is_optional_and_round_trips() {
    let packet = ClientTransformPacket {
        origin_x: 10,
        pos_x: 2.0,
        camera: Some(CameraPose {
            location: Vec3 {
                x: 2.0,
                y: 3.0,
                z: 4.0,
            },
            rotation: Rot {
                pitch: 1.0,
                yaw: 2.0,
                roll: 3.0,
            },
            fov: 90.0,
        }),
        ..Default::default()
    };
    let bytes = packet.encode();
    assert_eq!(bytes[140], 1);
    assert_eq!(ClientTransformPacket::decode(&bytes), Some(packet));
    let relayed = PlayerPacket::from_client(99, packet);
    assert_eq!(PlayerPacket::decode(&relayed.encode()), Some(relayed));

    let no_camera = ClientTransformPacket::default().encode();
    assert_eq!(no_camera[140], 0);
    assert_eq!(
        ClientTransformPacket::decode(&no_camera).unwrap().camera,
        None
    );
}

#[test]
fn camera_reserved_bytes_must_be_zero() {
    let mut bytes = ClientTransformPacket::default().encode();
    bytes[141] = 1;
    assert!(ClientTransformPacket::decode(&bytes).is_none());
}
#[test]
fn fixed_width_text_packets_reject_reserved_or_padding_bytes() {
    let mut name = begin(PacketType::PlayerName, 48);
    put_u32(&mut name, 8, 4);
    name[12] = 3;
    name[16..19].copy_from_slice(b"Fox");
    assert_eq!(player_name(&name), Some((4, "Fox".into())));
    name[13] = 1;
    assert!(player_name(&name).is_none());

    let mut appearance = begin(PacketType::PlayerAppearance, 1040);
    put_u32(&mut appearance, 8, 4);
    appearance[12..14].copy_from_slice(&3u16.to_le_bytes());
    appearance[16..19].copy_from_slice(b"car");
    assert_eq!(player_appearance(&appearance), Some((4, "car".into())));
    appearance[101] = 7;
    assert!(player_appearance(&appearance).is_none());
}
