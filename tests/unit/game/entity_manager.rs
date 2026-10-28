use super::*;

#[test]
fn stale_remote_packet_cannot_replace_newer_pose() {
    let now = Instant::now();
    let mut manager = EntityManager {
        epoch: 7,
        ..EntityManager::default()
    };
    manager.accept_packet(packet(9, 12), now);
    manager.accept_packet(packet(9, 11), now + Duration::from_millis(1));
    assert_eq!(manager.remotes.get(&9).unwrap().packet.sequence, 12);
}

#[test]
fn epoch_and_non_finite_packets_are_rejected() {
    let now = Instant::now();
    let mut manager = EntityManager {
        epoch: 7,
        ..EntityManager::default()
    };
    manager.accept_packet(packet(9, 1), now);
    let mut wrong_epoch = packet(10, 2);
    wrong_epoch.map_epoch = 8;
    manager.accept_packet(wrong_epoch, now);
    let mut nan = packet(11, 3);
    nan.pos_x = f32::NAN;
    manager.accept_packet(nan, now);
    assert_eq!(manager.remotes.len(), 1);
}

#[test]
fn spawn_grant_requires_every_authority_component() {
    let grant = SpawnGrant {
        map_epoch: 7,
        round_id: 3,
        spawn_generation: 8,
        ..SpawnGrant::default()
    };
    assert!(grant_is_current(grant, 7, 3, 8, true));
    assert!(!grant_is_current(grant, 8, 3, 8, true));
    assert!(!grant_is_current(grant, 7, 4, 8, true));
    assert!(!grant_is_current(grant, 7, 3, 9, true));
    assert!(!grant_is_current(grant, 7, 3, 8, false));
}

#[test]
fn managed_input_holds_before_grant_and_releases_once_authorized() {
    assert_eq!(input_action(false, false), Some("DisableInput"));
    assert_eq!(input_action(true, false), None);
    assert_eq!(input_action(true, true), Some("EnableInput"));
    assert_eq!(input_action(false, true), None);
}

#[test]
fn managed_readiness_requires_a_current_world_local_car() {
    assert!(local_car_ready_for_gameplay(true, true));
    assert!(!local_car_ready_for_gameplay(false, true));
    assert!(!local_car_ready_for_gameplay(true, false));
    assert!(!local_car_ready_for_gameplay(false, false));
}

#[test]
fn loading_reset_binds_session_content_and_live_native_level() {
    let mut map = ApprovedMap {
        id: "catalog-track".into(),
        native_id: "native-track".into(),
        content_hash: "hash-a".into(),
        content_verified: true,
        ..ApprovedMap::default()
    };
    assert!(native_load_binding_matches(
        "catalog-track",
        &map,
        "native-track:hash-a",
        "native-track"
    ));
    assert!(!native_load_binding_matches(
        "other-track",
        &map,
        "native-track:hash-a",
        "native-track"
    ));
    assert!(!native_load_binding_matches(
        "catalog-track",
        &map,
        "native-track:hash-b",
        "native-track"
    ));
    assert!(!native_load_binding_matches(
        "catalog-track",
        &map,
        "native-track:hash-a",
        "old-native-track"
    ));
    map.content_verified = false;
    assert!(!native_load_binding_matches(
        "catalog-track",
        &map,
        "native-track:hash-a",
        "native-track"
    ));
}

#[test]
fn failed_native_loader_clears_target_identity_before_retry() {
    let now = Instant::now();
    let mut manager = EntityManager {
        requested_travel: "native-track:hash-a".into(),
        native_load_epoch: 9,
        native_load_deadline: Some(now + Duration::from_secs(15)),
        native_load_timed_out: true,
        ..EntityManager::default()
    };
    manager.clear_failed_travel();
    assert!(manager.requested_travel.is_empty());
    assert_eq!(manager.native_load_epoch, 0);
    assert_eq!(manager.native_load_deadline, None);
    assert!(!manager.native_load_timed_out);
}

#[test]
fn timer_restore_does_not_restore_or_forget_disabled_deleter() {
    let mut manager = EntityManager {
        timer_original: Some((12.0, 0.2)),
        stopwatch_visibility: Some(0),
        deleter_original: Some(false),
        deleter_enable_pending: true,
        ..EntityManager::default()
    };
    manager.restore_timer();
    assert_eq!(manager.timer_original, None);
    assert_eq!(manager.stopwatch_visibility, None);
    assert_eq!(manager.deleter_original, Some(false));
    assert!(manager.deleter_enable_pending);
}

#[test]
fn world_cleanup_drops_replication_grants_and_discovery_caches() {
    let now = Instant::now();
    let mut manager = EntityManager {
        epoch: 7,
        synchronized: true,
        gameplay_ready: true,
        practice_tainted: true,
        native_start_anchor_verified: true,
        pending_spawn: Some(SpawnGrant::default()),
        authorized_spawn: Some((2, 3)),
        reset_spawn: Some((2, 3)),
        requested_travel: "native-track:hash-a".into(),
        native_load_deadline: Some(now + Duration::from_secs(10)),
        shared_level_seconds: 20.0,
        shared_level_sample: Some(now),
        next_ghost_manager_resolve: Some(now),
        next_deleter_resolve: Some(now),
        next_stopwatch_resolve: Some(now),
        pending_finish: true,
        ..EntityManager::default()
    };
    manager.accept_packet(packet(9, 1), now);
    manager.scalar_speeds.insert(Object::default(), Some(50.0));
    manager.clear_world_replication();
    assert!(
        !manager.synchronized && !manager.gameplay_ready && !manager.native_start_anchor_verified
    );
    assert!(
        manager.remotes.is_empty() && manager.actors.is_empty() && manager.scalar_speeds.is_empty()
    );
    assert_eq!(manager.pending_spawn, None);
    assert_eq!(manager.authorized_spawn, None);
    assert_eq!(manager.reset_spawn, None);
    assert_eq!(manager.shared_level_seconds, -1.0);
    assert_eq!(manager.shared_level_sample, None);
    assert_eq!(manager.next_ghost_manager_resolve, None);
    assert_eq!(manager.next_deleter_resolve, None);
    assert_eq!(manager.next_stopwatch_resolve, None);
    assert!(!manager.pending_finish);
    // Authorized travel survives replacing the world it is loading into.
    assert_eq!(manager.requested_travel, "native-track:hash-a");
    assert_eq!(
        manager.native_load_deadline,
        Some(now + Duration::from_secs(10))
    );
    assert!(manager.practice_tainted);
    let mut net = crate::network::NetworkManager::new();
    net.set_approved_map(crate::network::ApprovedMapMetadata {
        id: "catalog-track".into(),
        content_verified: true,
        start_anchor_verified: true,
        finish_hook_supported: true,
        ..crate::network::ApprovedMapMetadata::default()
    });
    manager.reset_world_state(&mut net, false);
    assert!(!net.approved_map().start_anchor_verified);
    assert!(!net.approved_map().finish_hook_supported);
    assert!(net.approved_map().content_verified);
    assert_eq!(net.approved_map().id, "catalog-track");
    assert!(!manager.practice_tainted);
}

fn packet(id: u32, sequence: u32) -> PlayerPacket {
    PlayerPacket {
        player_id: id,
        sequence,
        map_epoch: 7,
        progress: 0.5,
        ..PlayerPacket::default()
    }
}
