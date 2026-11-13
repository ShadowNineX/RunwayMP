use super::*;

#[test]
fn server_elapsed_rebases_the_native_stopwatch_without_restarting_the_race() {
    let base = native_stopwatch_start(130, 0.75, 12.25).unwrap();
    assert_eq!(130.75 - base, 12.25);
    let after_retry = native_stopwatch_start(152, 0.25, 33.75).unwrap();
    assert_eq!(after_retry, base);
    assert!(native_stopwatch_start(20, f32::NAN, 0.0).is_none());
    assert!(native_stopwatch_start(0, 0.0, 1.0).is_none());
}

#[test]
fn deleter_schedule_restarts_at_the_granted_spawn_time() {
    let original_times = [0.0, 4.0, 8.0];
    let original_positions = [0.0, 25_000.0, 50_000.0];
    let mut times = original_times;
    let mut positions = original_positions;
    assert!(offset_deleter_curve(
        &mut times,
        &mut positions,
        12_500,
        0.8
    ));
    assert_eq!(times, [10.0, 14.0, 18.0]);
    let wall_at = |points: [f32; 3], offsets: [f32; 3], seconds: f32| {
        let alpha = (seconds * 0.8 - points[0]) / (points[1] - points[0]);
        offsets[0] + (offsets[1] - offsets[0]) * alpha - 30_000.0 * (1.0 - seconds / points[2])
    };
    for elapsed in [0.0, 1.75, 5.0] {
        let original = wall_at(original_times, original_positions, elapsed);
        let shifted = wall_at(times, positions, elapsed + 12.5);
        assert!((original - shifted).abs() < 0.02);
    }
    let previous = (times, positions);
    assert!(!offset_deleter_curve(
        &mut times,
        &mut positions,
        2,
        f32::NAN
    ));
    assert_eq!((times, positions), previous);
}

#[test]
fn a_deleter_belongs_only_to_the_local_pawn_that_owns_it() {
    let local = Object(10);
    let other = Object(20);
    let missing = Object::default();
    assert!(personal_deleter_owner(local, local, local));
    assert!(!personal_deleter_owner(local, local, other));
    assert!(!personal_deleter_owner(local, other, local));
    assert!(!personal_deleter_owner(local, other, other));
    assert!(!personal_deleter_owner(local, local, missing));
    assert!(!personal_deleter_owner(missing, missing, missing));
}

#[test]
fn native_car_reset_is_reserved_for_retries_and_dead_pawns() {
    assert!(!needs_native_car_reset(false, false, false));
    assert!(needs_native_car_reset(false, true, false));
    assert!(needs_native_car_reset(false, false, true));
    assert!(!needs_native_car_reset(true, true, false));
}

#[test]
fn only_explicit_restart_input_retries_in_retry_mode() {
    assert!(!manual_retry_requested(false, false));
    assert!(manual_retry_requested(false, true));
    assert!(!manual_retry_requested(true, true));
}

#[test]
fn managed_travel_waits_for_the_worker_and_allows_active_reconnects() {
    for phase in [0, 1, 6, u8::MAX] {
        assert!(!managed_travel_phase(phase));
    }
    for phase in 2..=5 {
        assert!(managed_travel_phase(phase));
    }
}

#[test]
fn loopback_campaign_checks_the_csv_marker_but_uses_the_native_spawn() {
    let marker = Vec3 {
        x: 15_886.344,
        y: -8_498.412,
        z: 599.921,
    };
    let native = Anchor {
        position: Vec3 {
            z: 746.665,
            ..marker
        },
        rotation: Vec3::default(),
    };
    assert!(campaign_anchor_matches(marker, marker, &native));
    assert!(!campaign_anchor_matches(
        Vec3 {
            x: marker.x + 51.0,
            ..marker
        },
        marker,
        &native
    ));
    assert!(!campaign_anchor_matches(
        marker,
        marker,
        &Anchor {
            position: Vec3 {
                z: marker.z + 3_001.0,
                ..marker
            },
            ..native
        }
    ));
    assert!(!campaign_anchor_matches(
        marker,
        marker,
        &Anchor {
            rotation: Vec3 {
                x: f32::NAN,
                ..Vec3::default()
            },
            ..native
        }
    ));
}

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
fn reliable_retry_spawn_snaps_to_a_new_life_and_ignores_old_movement() {
    let mut manager = EntityManager {
        epoch: 7,
        ..EntityManager::default()
    };
    let now = Instant::now();
    let old = PlayerPacket {
        round_id: 3,
        spawn_generation: 1,
        pos_x: 10.0,
        ..packet(9, 50)
    };
    manager.accept_packet(old, now);
    manager.accept_packet(
        PlayerPacket {
            sequence: 0,
            spawn_generation: 2,
            pos_x: 80.0,
            ..old
        },
        now + Duration::from_millis(30),
    );
    manager.accept_packet(
        PlayerPacket {
            sequence: 51,
            ..old
        },
        now + Duration::from_millis(40),
    );
    let state = &manager.remotes[&9];
    assert_eq!(state.packet.spawn_generation, 2);
    assert_eq!(state.motion.sample(0.0).position[0], 80.0);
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
fn only_the_loaded_managed_track_may_clear_a_native_pause() {
    for phase in 2..=6 {
        assert!(keep_native_world_running(true, phase, true));
        assert!(!keep_native_world_running(true, phase, false));
        assert!(!keep_native_world_running(false, phase, true));
    }
    assert!(!keep_native_world_running(true, 0, true));
    assert!(!keep_native_world_running(true, 7, true));
}

#[test]
fn managed_readiness_requires_a_current_world_local_car() {
    assert!(local_car_ready_for_gameplay(true, true));
    assert!(!local_car_ready_for_gameplay(false, true));
    assert!(!local_car_ready_for_gameplay(true, false));
    assert!(!local_car_ready_for_gameplay(false, false));
    assert!(is_managed_car("newCar_C"));
    assert!(!is_managed_car("BP_BlueWarp_C"));
}

#[test]
fn managed_travel_waits_for_the_native_reset_handoff() {
    assert!(native_handoff_pending(Some(true), Some(false)));
    assert!(native_handoff_pending(Some(false), Some(true)));
    assert!(!native_handoff_pending(Some(false), Some(false)));
    assert!(!native_handoff_pending(None, None));
}

#[test]
fn same_world_travel_cannot_reuse_the_previous_start_actor() {
    assert!(native_start_replaced(Object::default(), Object(7)));
    assert!(!native_start_replaced(Object(7), Object::default()));
    assert!(!native_start_replaced(Object(7), Object(7)));
    assert!(native_start_replaced(Object(7), Object(8)));
}

#[test]
fn a_transient_pawn_loss_keeps_an_authorized_respawn_in_the_race() {
    assert!(retain_readiness_during_respawn(5, true, false));
    assert!(retain_readiness_during_respawn(5, false, true));
    assert!(retain_readiness_during_respawn(3, false, true));
    assert!(!retain_readiness_during_respawn(5, false, false));
    assert!(!retain_readiness_during_respawn(3, true, false));
    assert!(!retain_readiness_during_respawn(2, false, false));
}

#[test]
fn loading_reset_binds_session_content_and_requested_native_level() {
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
        "native-track:hash-a"
    ));
    assert!(!native_load_binding_matches(
        "other-track",
        &map,
        "native-track:hash-a"
    ));
    assert!(!native_load_binding_matches(
        "catalog-track",
        &map,
        "native-track:hash-b"
    ));
    assert!(!native_load_binding_matches(
        "catalog-track",
        &map,
        "old-native-track:hash-a"
    ));
    map.content_verified = false;
    assert!(!native_load_binding_matches(
        "catalog-track",
        &map,
        "native-track:hash-a"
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
        pending_spawn: Some(PendingSpawn {
            grant: SpawnGrant::default(),
            deadline: Instant::now() + NATIVE_RESPAWN_TIMEOUT,
            reset_started: true,
            blocker: "waiting for LevelReset to complete",
            dev_teleport: false,
            spawn_slot: 0,
            race_elapsed_ms: 0,
            deleter_rebased: false,
        }),
        authorized_spawn: Some((2, 3)),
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
    assert!(manager.pending_spawn.is_none());
    assert_eq!(manager.authorized_spawn, None);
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
