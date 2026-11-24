use runwaymp_server::match_runtime::{Command, MatchConfig, MatchPhase, MatchRuntime, Transform};

fn config(manual_start: bool, min_players: usize, mode: &str) -> MatchConfig {
    MatchConfig {
        room_id: "room".into(),
        worker_id: "worker".into(),
        mode: mode.into(),
        deleter_enabled: true,
        allow_join_in_progress: false,
        map_id: "level1-01".into(),
        map_epoch: 1,
        start: Transform::default(),
        finish_min: [0.0; 3],
        finish_max: [0.0; 3],
        has_finish_bounds: false,
        manual_start,
        min_players,
        max_players: 8,
        race_limit_ms: 100,
        finish_grace_ms: 10,
        results_duration_ms: 5,
    }
}

fn racing(manual_start: bool) -> MatchRuntime {
    let mut match_runtime = MatchRuntime::new(config(manual_start, 2, "retry")).unwrap();
    assert!(match_runtime.bind(1, "steam:one"));
    assert!(match_runtime.bind(2, "steam:two"));
    if manual_start {
        match_runtime.queue(Command::Start(vec!["steam:one".into(), "steam:two".into()]));
    }
    assert!(match_runtime.tick(0).changed);
    assert_eq!(match_runtime.state().phase, MatchPhase::Loading);
    assert!(match_runtime.ready(1, 0));
    assert!(match_runtime.ready(2, 0));
    assert!(match_runtime.tick(1).grant_spawn);
    assert_eq!(match_runtime.state().phase, MatchPhase::Staging);
    assert!(match_runtime.tick(3_001).changed);
    assert_eq!(match_runtime.state().phase, MatchPhase::Racing);
    match_runtime
}

#[test]
fn manual_start_loads_then_requires_every_connected_player_native_ready() {
    let mut runtime = MatchRuntime::new(config(true, 2, "retry")).unwrap();
    assert!(runtime.bind(1, "one"));
    assert!(runtime.bind(2, "two"));
    runtime.queue(Command::Start(vec!["one".into(), "two".into()]));
    assert!(runtime.tick(0).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Loading);
    assert!(runtime.ready(1, 0));
    assert!(!runtime.tick(1).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Loading);
    assert!(runtime.ready(2, 0));
    assert!(runtime.tick(2).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Staging);
}

#[test]
fn manual_start_waits_for_all_three_roster_members_across_transport_reconnect() {
    let mut runtime = MatchRuntime::new(config(true, 1, "retry")).unwrap();
    for (id, name) in [(1, "one"), (2, "two"), (3, "three")] {
        assert!(runtime.bind(id, name));
    }
    runtime.queue(Command::Start(vec![
        "one".into(),
        "two".into(),
        "three".into(),
    ]));
    assert!(!runtime.tick(0).grant_spawn);
    assert!(runtime.ready(1, 0));
    runtime.remove(2);
    runtime.remove(3);
    assert!(!runtime.tick(1).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Loading);

    assert!(runtime.bind(4, "two"));
    assert!(runtime.ready(4, 0));
    assert!(!runtime.tick(2).grant_spawn);
    assert!(runtime.bind(5, "three"));
    assert!(!runtime.tick(3).grant_spawn);
    assert!(runtime.ready(5, 0));
    assert!(runtime.tick(4).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Staging);
    for id in [1, 4, 5] {
        assert_eq!(runtime.player(id).unwrap().spawn_generation, 1);
    }
}

#[test]
fn manual_start_recovers_ready_survivors_after_bounded_native_travel_grace() {
    let mut recovery_config = config(true, 2, "retry");
    recovery_config.allow_join_in_progress = true;
    let mut runtime = MatchRuntime::new(recovery_config).unwrap();
    for (id, name) in [(1, "one"), (2, "two"), (3, "three")] {
        assert!(runtime.bind(id, name));
    }
    runtime.queue(Command::Start(vec![
        "one".into(),
        "two".into(),
        "three".into(),
    ]));
    assert!(runtime.tick(0).changed);
    assert!(runtime.ready(1, 0));
    assert!(runtime.ready(2, 0));
    runtime.remove(3);

    assert!(!runtime.tick(24_999).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Loading);
    assert!(runtime.tick(25_000).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Staging);
    assert_eq!(runtime.player(1).unwrap().spawn_generation, 1);
    assert_eq!(runtime.player(2).unwrap().spawn_generation, 1);

    // The failed traveler can reconnect only as a configured late join; it
    // does not block or replace the survivors' just-issued spawn grants.
    assert!(runtime.bind(4, "three"));
    let round = runtime.state().round_id;
    assert!(runtime.admit_late_spawn(4, round));
    assert_eq!(runtime.player(4).unwrap().spawn_generation, 1);
}

#[test]
fn staging_disconnect_cancels_manual_start_without_reentering_loading() {
    let mut runtime = MatchRuntime::new(config(true, 2, "retry")).unwrap();
    assert!(runtime.bind(1, "one"));
    assert!(runtime.bind(2, "two"));
    runtime.queue(Command::Start(vec!["one".into(), "two".into()]));
    assert!(runtime.tick(0).changed);
    assert!(runtime.ready(1, 0));
    assert!(runtime.ready(2, 0));
    assert!(runtime.tick(1).grant_spawn);
    assert_eq!(runtime.state().phase, MatchPhase::Staging);

    runtime.remove(2);
    assert!(runtime.tick(3_001).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Waiting);
    assert!(!runtime.tick(3_002).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Waiting);
}

#[test]
fn automatic_room_recovers_when_a_racer_disconnects_during_loading() {
    let mut runtime = MatchRuntime::new(config(false, 2, "retry")).unwrap();
    assert!(runtime.bind(1, "one"));
    assert!(runtime.bind(2, "two"));
    assert!(runtime.tick(0).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Loading);

    runtime.remove(2);
    assert!(runtime.tick(1).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Waiting);
    assert!(runtime.bind(3, "two"));
    assert!(runtime.tick(2).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Loading);
}

#[test]
fn rotation_resets_leases_and_advances_epoch() {
    let mut runtime = racing(false);
    let round = runtime.state().round_id;
    let one = runtime.player(1).unwrap().spawn_generation;
    let two = runtime.player(2).unwrap().spawn_generation;
    assert!(runtime.finish(1, round, one, 4_000));
    assert!(runtime.finish(2, round, two, 4_000));
    assert!(runtime.tick(4_000).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Results);
    let mut next = config(true, 2, "retry");
    next.map_id = "level1-02".into();
    next.map_epoch = 1;
    runtime.set_next_map(next).unwrap();
    let change = runtime.tick(4_001);
    assert!(change.map_changed);
    assert_eq!(runtime.state().phase, MatchPhase::Waiting);
    assert_eq!(runtime.state().map_id, "level1-02");
    assert_eq!(runtime.state().map_epoch, 2);
    assert_eq!(runtime.player(1).unwrap().spawn_generation, 0);
    assert!(runtime.consume_map_change().is_some());
    assert!(runtime.consume_map_change().is_none());
}

#[test]
fn retries_revoke_old_generation_and_finish_reaches_results() {
    let mut runtime = racing(false);
    let round = runtime.state().round_id;
    let one = runtime.player(1).unwrap().spawn_generation;
    assert_eq!(runtime.retry(1, round, one), Some(one + 1));
    assert!(!runtime.transform_allowed(1, round, one));
    let one = runtime.player(1).unwrap().spawn_generation;
    let two = runtime.player(2).unwrap().spawn_generation;
    assert!(runtime.finish(1, round, one, 4_000));
    assert!(runtime.finish(2, round, two, 4_001));
    assert!(runtime.tick(4_001).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Results);
}

#[test]
fn stale_native_revocation_cannot_revoke_another_players_staging_lease() {
    let mut runtime = MatchRuntime::new(config(false, 1, "retry")).unwrap();
    assert!(runtime.bind(1, "one"));
    assert!(runtime.bind(2, "two"));
    assert!(runtime.ready(1, 0));
    assert!(runtime.tick(0).grant_spawn);
    assert!(!runtime.native_not_ready(2, 0, 0));
    assert_eq!(runtime.state().phase, MatchPhase::Staging);
    assert!(runtime.player(1).unwrap().ready);
}

#[test]
fn disconnected_identity_reconnects_without_regaining_current_round_authority() {
    let mut runtime = racing(false);
    let round = runtime.state().round_id;
    let generation = runtime.player(1).unwrap().spawn_generation;
    runtime.remove(1);
    assert!(runtime.bind(3, "steam:one"));
    assert!(!runtime.transform_allowed(3, round, generation));
    assert!(runtime.player(3).unwrap().waiting_next);
}

#[test]
fn eliminated_one_life_racer_stays_eliminated_after_leaving_and_reconnecting() {
    let mut runtime = MatchRuntime::new(config(false, 2, "one_life")).unwrap();
    assert!(runtime.bind(1, "steam:one"));
    assert!(runtime.bind(2, "steam:two"));
    assert!(runtime.tick(0).changed);
    assert!(runtime.ready(1, 0));
    assert!(runtime.ready(2, 0));
    assert!(runtime.tick(1).grant_spawn);
    assert!(runtime.tick(3_001).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Racing);

    let round = runtime.state().round_id;
    let generation = runtime.player(1).unwrap().spawn_generation;
    assert!(runtime.death(1, round, generation));
    assert!(runtime.player(1).unwrap().eliminated);
    assert_eq!(runtime.retry(1, round, generation), None);
    assert!(!runtime.transform_allowed(1, round, generation));

    assert!(!runtime.leave(1));
    assert!(runtime.bind(3, "steam:one"));
    let player = runtime.player(3).unwrap();
    assert!(player.eliminated);
    assert!(player.waiting_next);
    assert_eq!(player.spawn_generation, generation);
    assert_eq!(runtime.retry(3, round, generation), None);
    assert!(!runtime.transform_allowed(3, round, generation));
}

#[test]
fn active_one_life_disconnect_forfeits_and_finished_racer_reconnects_terminal() {
    let mut runtime = MatchRuntime::new(config(false, 2, "one_life")).unwrap();
    assert!(runtime.bind(1, "steam:one"));
    assert!(runtime.bind(2, "steam:two"));
    assert!(runtime.tick(0).changed);
    assert!(runtime.ready(1, 0));
    assert!(runtime.ready(2, 0));
    assert!(runtime.tick(1).grant_spawn);
    assert!(runtime.tick(3_001).changed);
    let round = runtime.state().round_id;
    let winner_generation = runtime.player(2).unwrap().spawn_generation;

    assert!(runtime.finish(2, round, winner_generation, 4_000));
    assert!(runtime.leave(1));
    assert!(runtime.player(1).unwrap().eliminated);
    assert!(runtime.tick(4_001).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Results);

    assert!(!runtime.leave(2));
    assert!(runtime.bind(4, "steam:two"));
    let winner = runtime.player(4).unwrap();
    assert!(winner.finished);
    assert!(!winner.eliminated);
    assert_eq!(winner.spawn_generation, winner_generation);
}

#[test]
fn a_death_reports_one_crash_per_spawn_generation() {
    let mut runtime = racing(false);
    let round = runtime.state().round_id;
    let generation = runtime.player(1).unwrap().spawn_generation;

    assert!(runtime.death(1, round, generation));
    assert!(!runtime.death(1, round, generation));
    assert!(!runtime.transform_allowed(1, round, generation));
    assert!(
        !runtime.finish(1, round, generation, 4_000),
        "a delayed finish cannot complete the crashed life"
    );
    let next_generation = runtime
        .retry(1, round, generation)
        .expect("Retry mode grants a new life");
    assert!(runtime.death(1, round, next_generation));
}

#[test]
fn invalid_configs_fail_closed() {
    let mut invalid = config(false, 1, "retry");
    invalid.map_id = "../unsafe".into();
    assert!(MatchRuntime::new(invalid).is_err());
    let mut invalid = config(false, 9, "retry");
    invalid.max_players = 8;
    assert!(MatchRuntime::new(invalid).is_err());
}
