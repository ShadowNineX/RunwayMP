use super::*;

fn ignore_remote(_: &PlayerPacket) {}
fn ignore_left(_: u32) {}

fn car_bump(epoch: u32, sequence: u32, issued_ms: u64) -> Vec<u8> {
    let mut packet = vec![0; CarBumpPacket::SIZE];
    packet[0..4].copy_from_slice(&protocol::MAGIC.to_le_bytes());
    packet[4] = protocol::VERSION;
    packet[5] = PacketType::CarBump as u8;
    packet[6..8].copy_from_slice(&(CarBumpPacket::SIZE as u16).to_le_bytes());
    packet[8..12].copy_from_slice(&epoch.to_le_bytes());
    packet[12..16].copy_from_slice(&sequence.to_le_bytes());
    packet[16..24].copy_from_slice(&issued_ms.to_le_bytes());
    packet[24..28].copy_from_slice(&12f32.to_le_bytes());
    packet
}

fn packet(typ: PacketType, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    bytes[0..4].copy_from_slice(&protocol::MAGIC.to_le_bytes());
    bytes[4] = protocol::VERSION;
    bytes[5] = typ as u8;
    bytes[6..8].copy_from_slice(&(size as u16).to_le_bytes());
    bytes
}

fn match_state(phase: u8, round: u32, map_epoch: u32, map_id: &str) -> Vec<u8> {
    let mut bytes = packet(PacketType::MatchState, 112);
    bytes[8] = phase;
    bytes[9] = 0;
    bytes[10] = map_id.len() as u8;
    bytes[12..16].copy_from_slice(&round.to_le_bytes());
    bytes[16..20].copy_from_slice(&map_epoch.to_le_bytes());
    bytes[24..32].copy_from_slice(&12_345u64.to_le_bytes());
    bytes[32..32 + map_id.len()].copy_from_slice(map_id.as_bytes());
    bytes[96..104].copy_from_slice(&12_000u64.to_le_bytes());
    bytes
}

fn spawn_grant(round: u32, generation: u32, map_epoch: u32) -> Vec<u8> {
    let mut bytes = packet(PacketType::SpawnGrant, SpawnGrantPacket::SIZE);
    bytes[8..12].copy_from_slice(&7u32.to_le_bytes());
    bytes[12..16].copy_from_slice(&round.to_le_bytes());
    bytes[16..20].copy_from_slice(&generation.to_le_bytes());
    bytes[20..24].copy_from_slice(&map_epoch.to_le_bytes());
    bytes
}

fn session_state(map_epoch: u32, map_id: &str) -> Vec<u8> {
    let mut bytes = packet(PacketType::SessionState, 88);
    bytes[8..12].copy_from_slice(&7u32.to_le_bytes());
    bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&map_epoch.to_le_bytes());
    bytes[20] = map_id.len() as u8;
    bytes[21] = DEFAULT_RULES;
    bytes[24..24 + map_id.len()].copy_from_slice(map_id.as_bytes());
    bytes
}

fn managed_session() -> NetworkManager {
    NetworkManager {
        state: State::Connected,
        local_player_id: 7,
        has_session: true,
        session_epoch: 41,
        session_map: "level1-01".into(),
        managed_match: true,
        ..NetworkManager::new()
    }
}

#[test]
fn reliable_peer_spawn_is_a_remote_snapshot_and_never_grants_local_driving() {
    let mut network = managed_session();
    network.match_phase = 5;
    network.round_id = 3;
    network.roster.insert(8);
    network.crashed_generations.insert(8, 1);
    let mut snapshots = Vec::new();
    let mut remote = |packet: &PlayerPacket| snapshots.push(*packet);
    let mut left = ignore_left;
    let grant = SpawnGrantPacket {
        player_id: 8,
        round_id: 3,
        map_epoch: 41,
        spawn_generation: 2,
        pos_x: 80.0,
        ..Default::default()
    };
    network.handle_packet(1, &grant.encode(), false, &mut remote, &mut left);
    network.handle_packet(
        1,
        &SpawnGrantPacket {
            spawn_generation: 1,
            ..grant
        }
        .encode(),
        true,
        &mut remote,
        &mut left,
    );
    network.handle_packet(1, &grant.encode(), true, &mut remote, &mut left);
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].spawn_generation, 2);
    assert_eq!(snapshots[0].pos_x, 80.0);
    assert!(network.take_spawn_grant().is_none());
    assert_eq!(network.spawn_generation(), 0);
}

#[test]
fn car_bump_clock_age_and_future_gates_match_relay_policy() {
    let mut network = NetworkManager::new();
    network.state = State::Connected;
    network.has_session = true;
    network.session_epoch = 9;
    network.rules = CAR_BUMPS_ENABLED;
    network.level_clock = Some((9, 7, 1_000, Instant::now()));
    let mut remote = ignore_remote;
    let mut left = ignore_left;

    network.handle_packet(1, &car_bump(9, 1, 1_000), true, &mut remote, &mut left);
    assert_eq!(network.take_car_bumps().len(), 1);

    network.handle_packet(1, &car_bump(9, 2, 499), true, &mut remote, &mut left);
    network.handle_packet(1, &car_bump(9, 3, 1_251), true, &mut remote, &mut left);
    assert!(network.take_car_bumps().is_empty());
}

#[test]
fn managed_state_and_spawn_grant_must_bind_to_current_session_map() {
    let mut network = managed_session();
    let mut remote = ignore_remote;
    let mut left = ignore_left;

    network.handle_packet(
        1,
        &match_state(5, 3, 41, "level1-01"),
        true,
        &mut remote,
        &mut left,
    );
    assert_eq!(network.match_phase(), 5);
    assert_eq!(network.round_id(), 3);

    network.handle_packet(
        1,
        &match_state(6, 4, 40, "level1-01"),
        true,
        &mut remote,
        &mut left,
    );
    network.handle_packet(
        1,
        &match_state(6, 4, 41, "other-map"),
        true,
        &mut remote,
        &mut left,
    );
    assert_eq!(network.match_phase(), 5);
    assert_eq!(network.round_id(), 3);

    network.handle_packet(1, &spawn_grant(3, 1, 40), true, &mut remote, &mut left);
    assert!(network.take_spawn_grant().is_none());
    assert_eq!(network.spawn_generation(), 0);

    network.native_ready_sent = true;
    network.handle_packet(1, &spawn_grant(3, 1, 41), true, &mut remote, &mut left);
    assert_eq!(network.spawn_generation(), 1);
    assert_eq!(network.take_spawn_grant().unwrap().map_epoch, 41);
}

#[test]
fn queued_correction_is_discarded_when_retry_grant_arrives() {
    let mut network = managed_session();
    let mut remote = ignore_remote;
    let mut left = ignore_left;
    network.round_id = 3;
    network.spawn_generation = 1;
    network.native_ready_sent = true;
    let correction = PlayerPacket {
        player_id: 7,
        map_epoch: 41,
        round_id: 3,
        spawn_generation: 1,
        ..PlayerPacket::default()
    };
    network.handle_packet(0, &correction.encode(), true, &mut remote, &mut left);
    assert!(network.local_correction.is_some());
    network.handle_packet(1, &spawn_grant(3, 2, 41), true, &mut remote, &mut left);
    assert!(network.take_local_correction().is_none());
    assert_eq!(network.take_spawn_grant().unwrap().spawn_generation, 2);
    network.handle_packet(0, &correction.encode(), true, &mut remote, &mut left);
    assert!(network.take_local_correction().is_none());
}

#[test]
fn reconnect_lifecycle_blocks_local_grants_until_the_next_round() {
    let mut network = managed_session();
    let mut remote = ignore_remote;
    let mut left = ignore_left;
    network.handle_packet(
        1,
        &match_state(5, 3, 41, "level1-01"),
        true,
        &mut remote,
        &mut left,
    );
    network.native_ready_sent = true;
    let eliminated = protocol::encode_lifecycle(7, 3, 1, protocol::LIFECYCLE_ELIMINATED).unwrap();
    network.handle_packet(1, &eliminated, true, &mut remote, &mut left);
    assert!(network.is_eliminated());
    assert!(!network.is_finished());
    network.handle_packet(1, &spawn_grant(3, 2, 41), true, &mut remote, &mut left);
    assert!(network.take_spawn_grant().is_none());
    network.handle_packet(
        1,
        &match_state(3, 4, 41, "level1-01"),
        true,
        &mut remote,
        &mut left,
    );
    assert!(!network.local_round_complete());
    let finished = protocol::encode_lifecycle(7, 4, 1, protocol::LIFECYCLE_FINISHED).unwrap();
    network.handle_packet(1, &finished, true, &mut remote, &mut left);
    assert!(network.is_finished());
    assert!(!network.is_eliminated());
}

#[test]
fn a_remote_crash_is_deduplicated_and_cannot_revive_the_old_car() {
    let mut network = managed_session();
    network.match_phase = 5;
    network.round_id = 3;
    network.managed_state_seen = true;
    network.roster.insert(8);
    let crash = RemoteCrashPacket {
        player_id: 8,
        map_epoch: 41,
        round_id: 3,
        spawn_generation: 2,
        ..RemoteCrashPacket::default()
    };
    let mut packets = Vec::new();
    let mut remote = |packet: &PlayerPacket| packets.push(packet.spawn_generation);
    let mut left = ignore_left;
    network.handle_packet(1, &crash.encode(), true, &mut remote, &mut left);
    network.handle_packet(1, &crash.encode(), true, &mut remote, &mut left);
    assert_eq!(network.take_remote_crashes(), [crash]);
    for spawn_generation in [2, 3] {
        let transform = PlayerPacket {
            player_id: 8,
            map_epoch: 41,
            round_id: 3,
            spawn_generation,
            ..PlayerPacket::default()
        };
        network.handle_packet(0, &transform.encode(), false, &mut remote, &mut left);
    }
    assert_eq!(packets, [3]);
}

#[test]
fn reset_session_discards_managed_clock_and_round_state_for_reconnect() {
    let mut network = managed_session();
    network.match_phase = 5;
    network.round_id = 8;
    network.spawn_generation = 4;
    network.match_deadline_ms = 999;
    network.race_start_ms = 777;
    network.clock_offset_ms = -123;
    network.clock_received = Some(Instant::now());
    network.clock_uncertainty_ms = 1;
    network.next_ping = Some(Instant::now());
    network.last_ping_ms = 44;

    network.reset_session();

    assert_eq!(network.match_phase(), 0);
    assert_eq!(network.round_id(), 0);
    assert_eq!(network.spawn_generation(), 0);
    assert_eq!(network.match_deadline_ms, 0);
    assert_eq!(network.race_start_ms, 0);
    assert_eq!(network.clock_offset_ms, 0);
    assert!(!network.clock_ready());
    assert!(network.next_ping.is_none());
    assert_eq!(network.last_ping_ms, 0);
}

#[test]
fn managed_map_epoch_change_resets_round_namespace_before_new_state() {
    let mut network = managed_session();
    network.match_phase = 5;
    network.match_mode = 1;
    network.round_id = 9;
    network.spawn_generation = 3;
    network.match_deadline_ms = 500;
    network.race_start_ms = 400;
    network.spawn_grant = Some(SpawnGrantPacket {
        player_id: 7,
        round_id: 9,
        spawn_generation: 3,
        map_epoch: 41,
        ..SpawnGrantPacket::default()
    });
    let mut remote = ignore_remote;
    let mut left = ignore_left;

    network.handle_packet(
        1,
        &session_state(42, "level2-01"),
        true,
        &mut remote,
        &mut left,
    );
    assert_eq!(network.get_session_epoch(), 42);
    assert_eq!(network.get_session_map(), "level2-01");
    assert_eq!(network.match_phase(), 0);
    assert_eq!(network.round_id(), 0);
    assert_eq!(network.spawn_generation(), 0);
    assert!(network.take_spawn_grant().is_none());

    network.handle_packet(
        1,
        &match_state(1, 0, 42, "level2-01"),
        true,
        &mut remote,
        &mut left,
    );
    assert_eq!(network.match_phase(), 1);
    assert_eq!(network.round_id(), 0);
}

#[test]
fn native_ready_requires_verified_finish_hook_and_a_queued_packet() {
    let mut network = managed_session();
    network.ready_intent = true;
    network.approved_map = ApprovedMapMetadata {
        id: "level1-01".into(),
        content_verified: true,
        start_anchor_verified: true,
        finish_hook_supported: false,
        ..ApprovedMapMetadata::default()
    };

    assert!(!network.report_native_ready());
    assert!(!network.native_ready_sent);

    network.approved_map.finish_hook_supported = true;
    // This unit fixture has no ENet peer. A failed queue must not claim
    // that native readiness reached the worker.
    assert!(!network.report_native_ready());
    assert!(!network.native_ready_sent);
}

#[test]
fn native_ready_can_repeat_when_loading_advances_to_an_active_round() {
    let mut network = managed_session();
    network.ready_intent = true;
    network.managed_state_seen = true;
    network.approved_map = ApprovedMapMetadata {
        id: "level1-01".into(),
        content_verified: true,
        start_anchor_verified: true,
        finish_hook_supported: true,
        ..ApprovedMapMetadata::default()
    };
    network.match_phase = 1;
    assert!(!network.native_ready_prerequisites_met());
    network.match_phase = 0; // worker-confirmed waiting.
    assert!(network.native_ready_prerequisites_met());
    network.native_ready_sent = true;
    assert!(!network.native_ready_prerequisites_met());
    network.match_phase = 5;
    network.round_id = 1;
    assert!(network.native_ready_prerequisites_met());
    network.native_ready_round = 1;
    assert!(!network.native_ready_prerequisites_met());
    network.managed_state_seen = false;
    assert!(!network.native_ready_prerequisites_met());
}

#[test]
fn native_readiness_revocation_clears_the_lease_once_and_blocks_start() {
    let mut network = managed_session();
    network.match_phase = 5;
    network.spawn_generation = 3;
    network.spawn_grant = Some(SpawnGrantPacket {
        spawn_generation: 3,
        ..SpawnGrantPacket::default()
    });
    network.clock_received = Some(Instant::now());
    network.clock_uncertainty_ms = 1;
    network.native_ready_sent = true;
    assert!(network.start_allowed());

    // The first invalidation consumes the sent lease. Repeating the same
    // world-loss signal cannot queue a second revocation.
    assert!(network.revoke_native_ready());
    assert!(!network.native_ready_sent);
    assert_eq!(network.spawn_generation, 0);
    assert!(network.spawn_grant.is_none());
    assert!(!network.start_allowed());
    assert!(!network.revoke_native_ready());

    network.native_ready_sent = true;
    network.set_ready_intent(false);
    assert!(!network.native_ready_sent);
    network.ready_intent = true;
    network.native_ready_sent = true;
    network.set_native_start_anchor_verified(false);
    assert!(!network.native_ready_sent);
    network.approved_map.start_anchor_verified = true;
    network.native_ready_sent = true;
    network.set_native_finish_hook_supported(false);
    assert!(!network.native_ready_sent);
}

#[test]
fn approved_map_identity_change_revokes_native_ready_lease() {
    let mut network = managed_session();
    network.native_ready_sent = true;
    network.approved_map = ApprovedMapMetadata {
        id: "level1-01".into(),
        revision: "first".into(),
        content_verified: true,
        start_anchor_verified: true,
        finish_hook_supported: true,
        ..ApprovedMapMetadata::default()
    };
    let mut replacement = network.approved_map.clone();
    replacement.content_hash = "changed".into();
    network.set_approved_map(replacement);
    assert!(!network.native_ready_sent);
}

#[test]
fn managed_phase_rollback_discards_queued_staging_grant() {
    let mut network = managed_session();
    network.match_phase = 3;
    network.round_id = 7;
    network.spawn_generation = 2;
    network.spawn_grant = Some(SpawnGrantPacket {
        player_id: 7,
        round_id: 7,
        spawn_generation: 2,
        map_epoch: 41,
        ..SpawnGrantPacket::default()
    });
    let mut remote = ignore_remote;
    let mut left = ignore_left;
    network.handle_packet(
        1,
        &match_state(0, 7, 41, "level1-01"),
        true,
        &mut remote,
        &mut left,
    );
    assert_eq!(network.match_phase(), 0);
    assert_eq!(network.spawn_generation(), 0);
    assert!(network.take_spawn_grant().is_none());
}

#[test]
fn staging_grant_arriving_after_native_revocation_is_ignored() {
    let mut network = managed_session();
    network.match_phase = 3;
    network.round_id = 7;
    network.native_ready_sent = true;
    assert!(network.revoke_native_ready());
    let mut remote = ignore_remote;
    let mut left = ignore_left;
    network.handle_packet(1, &spawn_grant(7, 1, 41), true, &mut remote, &mut left);
    assert_eq!(network.spawn_generation(), 0);
    assert!(network.take_spawn_grant().is_none());
}
