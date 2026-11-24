use runwaymp_server::{
    match_runtime::{MatchConfig, MatchPhase, MatchRuntime, Transform},
    platform::{MapRevision, Platform, RoomSettings, WorkerAssignment, WorkerCommand, Workers},
};

#[derive(Default)]
struct TestWorkers;

impl Workers for TestWorkers {
    fn allocate(&mut self, room_id: &str, _: &RoomSettings) -> Result<WorkerAssignment, String> {
        Ok(WorkerAssignment {
            ip: "127.0.0.1".into(),
            port: 18_800,
            instance_id: format!("worker-{room_id}"),
            ..WorkerAssignment::default()
        })
    }

    fn release(&mut self, _: &str) {}

    fn command(&mut self, _: &str, _: WorkerCommand) -> Result<(), String> {
        Ok(())
    }
}

fn map() -> MapRevision {
    MapRevision {
        id: "level1-01".into(),
        revision: "rev".into(),
        display_name: "Test map".into(),
        modes: vec!["retry".into(), "one_life".into()],
        ..MapRevision::default()
    }
}

fn settings(round_limit_minutes: u8) -> RoomSettings {
    RoomSettings {
        name: "Round limit test".into(),
        custom: true,
        public: false,
        mode: "retry".into(),
        deleter_enabled: true,
        allow_join_in_progress: true,
        round_limit_minutes,
        playlist: vec![map()],
    }
}

#[test]
fn custom_limits_are_constrained_and_quick_play_is_fixed_at_three_minutes() {
    let mut platform = Platform::new(TestWorkers, [map()], 4);
    let room = platform.create_room("host", settings(0)).unwrap();
    let room_id = room["room"]["id"].as_str().unwrap().to_owned();
    assert_eq!(room["room"]["round_limit_minutes"], 0);

    assert_eq!(
        platform
            .create_room("invalid", settings(4))
            .unwrap_err()
            .status,
        400
    );

    let mut five_minutes = settings(5);
    let changed = platform
        .change_settings("host", &room_id, five_minutes.clone(), None, None, Some(5))
        .unwrap();
    assert_eq!(changed["room"]["round_limit_minutes"], 5);

    // An older HTTP client does not send the new field; its update must not
    // silently turn an existing time limit off.
    five_minutes.round_limit_minutes = 0;
    let preserved = platform
        .change_settings("host", &room_id, five_minutes, None, None, None)
        .unwrap();
    assert_eq!(preserved["room"]["round_limit_minutes"], 5);

    let quick_play = platform.quick_play_outcome("quick", "retry").unwrap();
    assert_eq!(quick_play.value["room"]["round_limit_minutes"], 3);
}

fn runtime(race_limit_ms: u64) -> MatchRuntime {
    MatchRuntime::new(MatchConfig {
        room_id: "room".into(),
        worker_id: "worker".into(),
        mode: "retry".into(),
        deleter_enabled: true,
        allow_join_in_progress: false,
        map_id: "level1-01".into(),
        map_epoch: 1,
        start: Transform::default(),
        finish_min: [0.0; 3],
        finish_max: [0.0; 3],
        has_finish_bounds: false,
        manual_start: false,
        min_players: 2,
        max_players: 8,
        race_limit_ms,
        finish_grace_ms: 25,
        results_duration_ms: 25,
    })
    .unwrap()
}

#[test]
fn no_limit_has_no_race_deadline_until_first_finisher_starts_grace() {
    let mut runtime = runtime(0);
    assert!(runtime.bind(1, "steam:one"));
    assert!(runtime.bind(2, "steam:two"));
    assert!(runtime.tick(0).changed);
    assert!(runtime.ready(1, 0));
    assert!(runtime.ready(2, 0));
    assert!(runtime.tick(1).grant_spawn);
    assert!(runtime.tick(3_001).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Racing);
    assert_eq!(runtime.state().deadline_ms, None);

    assert!(!runtime.tick(9_999_999).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Racing);

    let round = runtime.state().round_id;
    let generation = runtime.player(1).unwrap().spawn_generation;
    assert!(runtime.finish(1, round, generation, 10_000_000));
    assert_eq!(runtime.state().deadline_ms, Some(10_000_025));
    assert!(!runtime.tick(10_000_024).changed);
    assert!(runtime.tick(10_000_025).changed);
    assert_eq!(runtime.state().phase, MatchPhase::Results);
}
