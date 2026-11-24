use runwaymp_server::platform::*;
use std::time::{Duration, SystemTime};

#[derive(Default)]
struct TestWorkers {
    commands: Vec<(String, WorkerCommand)>,
}
impl Workers for TestWorkers {
    fn allocate(
        &mut self,
        room_id: &str,
        _: &RoomSettings,
    ) -> std::result::Result<WorkerAssignment, String> {
        Ok(WorkerAssignment {
            ip: "127.0.0.1".into(),
            port: 18800,
            instance_id: format!("worker-{room_id}"),
            ..WorkerAssignment::default()
        })
    }
    fn release(&mut self, _: &str) {}
    fn command(
        &mut self,
        room_id: &str,
        command: WorkerCommand,
    ) -> std::result::Result<(), String> {
        self.commands.push((room_id.into(), command));
        Ok(())
    }
}

fn map(id: &str) -> MapRevision {
    MapRevision {
        id: id.into(),
        revision: "rev".into(),
        display_name: id.into(),
        local_campaign: true,
        modes: vec!["retry".into(), "one_life".into()],
        ..MapRevision::default()
    }
}

fn settings() -> RoomSettings {
    RoomSettings {
        name: "Test room".into(),
        custom: true,
        public: false,
        mode: "retry".into(),
        deleter_enabled: true,
        allow_join_in_progress: true,
        round_limit_minutes: 0,
        playlist: vec![map("level1-01")],
    }
}

#[test]
fn retry_host_can_start_without_human_ready_after_minimum_admission() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                public: true,
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform.join_room("guest", &id, false).unwrap();
    assert_eq!(platform.me("host").unwrap()["can_start"], false);
    assert_eq!(platform.start("host", &id).unwrap_err().status, 409);
    let host_claims = platform.reservation_claims(&id, "host").unwrap();
    platform.confirm_admission(&host_claims).unwrap();
    let members = platform.me("host").unwrap()["members"]
        .as_array()
        .unwrap()
        .clone();
    assert!(members.iter().all(|member| member["admitted"] == false));
    platform.mark_connected(&id, "host");
    assert_eq!(platform.me("host").unwrap()["can_start"], false);
    assert_eq!(platform.start("host", &id).unwrap_err().status, 409);
    let guest_claims = platform.reservation_claims(&id, "guest").unwrap();
    platform.confirm_admission(&guest_claims).unwrap();
    platform.mark_connected(&id, "guest");
    let lobby = platform.me("host").unwrap();
    assert_eq!(lobby["can_start"], true);
    assert_eq!(lobby["own_ready"], false);
    assert!(
        lobby["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|member| member["lobby_ready"] == false)
    );
    assert_eq!(
        platform.set_ready("host", &id, true).unwrap()["status"],
        "not_required"
    );
    assert_eq!(platform.start("guest", &id).unwrap_err().status, 403);
    assert_eq!(platform.start("host", &id).unwrap()["status"], "accepted");
}

#[test]
fn one_life_still_requires_every_admitted_member_to_be_lobby_ready() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                public: true,
                mode: "one_life".into(),
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform.join_room("guest", &id, false).unwrap();
    for player in ["host", "guest"] {
        let claims = platform.reservation_claims(&id, player).unwrap();
        platform.confirm_admission(&claims).unwrap();
        platform.mark_connected(&id, player);
    }
    platform.set_ready("host", &id, true).unwrap();
    assert_eq!(platform.start("host", &id).unwrap_err().status, 409);
    platform.set_ready("guest", &id, true).unwrap();
    assert_eq!(platform.start("guest", &id).unwrap_err().status, 403);
    assert_eq!(platform.start("host", &id).unwrap()["status"], "accepted");
}

#[test]
fn switching_modes_clears_manual_one_life_readiness() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                mode: "one_life".into(),
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    let claims = platform.reservation_claims(&id, "host").unwrap();
    platform.confirm_admission(&claims).unwrap();
    platform.mark_connected(&id, "host");
    platform.set_ready("host", &id, true).unwrap();
    assert_eq!(platform.me("host").unwrap()["own_ready"], true);

    let retry = platform
        .change_settings("host", &id, settings(), None, None, None)
        .unwrap();
    assert_eq!(retry["own_ready"], false);
    assert_eq!(retry["can_start"], true);

    let one_life = platform
        .change_settings(
            "host",
            &id,
            RoomSettings {
                mode: "one_life".into(),
                ..settings()
            },
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(one_life["own_ready"], false);
    assert_eq!(one_life["can_start"], false);
}

#[test]
fn one_life_returners_can_rejoin_a_closed_active_race() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                public: true,
                mode: "one_life".into(),
                allow_join_in_progress: false,
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform.join_room("guest", &id, false).unwrap();
    let guest_claims = platform.reservation_claims(&id, "guest").unwrap();
    platform.confirm_admission(&guest_claims).unwrap();
    platform.mark_connected(&id, "guest");
    for phase in [RACING, RESULTS] {
        platform
            .update_worker(
                &id,
                WorkerSnapshot {
                    phase: phase.into(),
                    ..WorkerSnapshot::default()
                },
            )
            .unwrap();
        platform.leave("guest", &id).unwrap();
        assert_eq!(
            platform.directory("local", Some("guest"))["rooms"][0]["joinable"],
            true
        );
        assert_eq!(
            platform.directory("local", Some("new"))["rooms"][0]["joinable"],
            false
        );
        assert_eq!(
            platform.join_room("new", &id, false).unwrap_err().status,
            409
        );
        assert!(platform.join_room("guest", &id, false).unwrap()["admission_token"].is_string());
    }
}

#[test]
fn one_life_rotation_clears_a_disconnected_slot_and_preserves_the_cast_vote() {
    let maps = [map("level1-01"), map("level1-02")];
    let mut platform = Platform::new(TestWorkers::default(), maps, 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                mode: "one_life".into(),
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform.join_room("guest", &id, true).unwrap();
    for player in ["host", "guest"] {
        let claims = platform.reservation_claims(&id, player).unwrap();
        platform.confirm_admission(&claims).unwrap();
        platform.mark_connected(&id, player);
    }
    for phase in [RACING, RESULTS] {
        platform
            .update_worker(
                &id,
                WorkerSnapshot {
                    phase: phase.into(),
                    map_id: "level1-01".into(),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let ballot = platform.me("guest").unwrap();
    platform
        .vote(
            "guest",
            &id,
            "level1-01",
            "rev",
            ballot["ballot_generation"].as_u64().unwrap(),
        )
        .unwrap();
    let now = SystemTime::now();
    platform.mark_disconnected(&id, "guest", now);
    platform.tick(now + Duration::from_secs(20));
    let results = platform.me("host").unwrap();
    assert_eq!(results["room"]["players"], 2);
    assert_eq!(results["replay"]["votes"], 1);

    platform
        .update_worker(
            &id,
            WorkerSnapshot {
                phase: PREPARING.into(),
                ..Default::default()
            },
        )
        .unwrap();
    platform
        .update_worker(
            &id,
            WorkerSnapshot {
                phase: WAITING.into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(platform.me("guest").unwrap()["room"].is_null());
    platform.set_ready("host", &id, true).unwrap();
    let next_lobby = platform.me("host").unwrap();
    assert_eq!(next_lobby["room"]["players"], 1);
    assert_eq!(next_lobby["room"]["playlist"][0]["id"], "level1-01");
    assert_eq!(next_lobby["can_start"], true);
    assert_eq!(platform.start("host", &id).unwrap()["status"], "accepted");
}

#[test]
fn closed_lobby_connections_expire_and_a_live_guest_takes_ownership() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform.create_room("host", settings()).unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform.join_room("guest", &id, true).unwrap();
    for player in ["host", "guest"] {
        let claims = platform.reservation_claims(&id, player).unwrap();
        platform.confirm_admission(&claims).unwrap();
        platform.mark_connected(&id, player);
    }
    let now = SystemTime::now();
    platform.mark_disconnected(&id, "host", now);
    platform.set_ready("guest", &id, true).unwrap();
    platform.tick(now + Duration::from_secs(10));
    assert_eq!(platform.me("guest").unwrap()["owner_id"], "host");
    platform.tick(now + Duration::from_secs(16));
    let lobby = platform.me("guest").unwrap();
    assert_eq!(lobby["owner_id"], "guest");
    assert_eq!(lobby["can_start"], true);
    assert!(platform.me("host").unwrap()["room"].is_null());
}

#[test]
fn a_full_one_life_round_reserves_the_disconnected_life_for_its_owner() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                public: true,
                mode: "one_life".into(),
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    let peers = ["host", "a", "b", "c", "d", "e", "f", "guest"];
    for player in peers {
        if player != "host" {
            platform.join_room(player, &id, false).unwrap();
        }
        let claims = platform.reservation_claims(&id, player).unwrap();
        platform.confirm_admission(&claims).unwrap();
        platform.mark_connected(&id, player);
    }
    platform
        .update_worker(
            &id,
            WorkerSnapshot {
                phase: RACING.into(),
                ..Default::default()
            },
        )
        .unwrap();
    platform.leave("guest", &id).unwrap();
    assert_eq!(
        platform.directory("local", Some("new"))["rooms"][0]["joinable"],
        false
    );
    assert_eq!(
        platform.join_room("new", &id, false).unwrap_err().status,
        409
    );
    assert!(platform.join_room("guest", &id, false).unwrap()["admission_token"].is_string());
}

#[test]
fn results_ballot_is_bounded_and_rejects_stale_votes() {
    let maps = (0..8)
        .map(|n| map(&format!("level-{n}")))
        .collect::<Vec<_>>();
    let mut platform = Platform::new(TestWorkers::default(), maps.clone(), 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                playlist: maps,
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform
        .update_worker(
            &id,
            WorkerSnapshot {
                phase: RESULTS.into(),
                ..WorkerSnapshot::default()
            },
        )
        .unwrap();
    let room = platform.room("host", &id).unwrap();
    assert_eq!(
        room["ballot"].as_array().unwrap().len(),
        MAX_BALLOT_CANDIDATES
    );
    let generation = room["ballot_generation"].as_u64().unwrap();
    let choice = room["ballot"][0]["id"].as_str().unwrap();
    assert_eq!(
        platform
            .vote("host", &id, choice, "rev", generation - 1)
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        platform
            .vote("host", &id, choice, "rev", generation)
            .unwrap()["status"],
        "recorded"
    );
}

#[test]
fn replay_is_separate_and_no_votes_advance_to_another_map() {
    let maps = [map("level-a"), map("level-b")];
    for vote_replay in [false, true] {
        let mut platform = Platform::new(TestWorkers::default(), maps.clone(), 4);
        let room = platform
            .create_room(
                "host",
                RoomSettings {
                    playlist: maps.to_vec(),
                    ..settings()
                },
            )
            .unwrap();
        let id = room["room"]["id"].as_str().unwrap().to_owned();
        platform
            .update_worker(
                &id,
                WorkerSnapshot {
                    phase: RESULTS.into(),
                    map_id: "level-a".into(),
                    ..WorkerSnapshot::default()
                },
            )
            .unwrap();
        let results = platform.room("host", &id).unwrap();
        assert_eq!(results["replay"]["id"], "level-a");
        assert_eq!(results["ballot"].as_array().unwrap().len(), 1);
        assert_eq!(results["ballot"][0]["id"], "level-b");
        if vote_replay {
            let generation = results["ballot_generation"].as_u64().unwrap();
            platform
                .vote("host", &id, "level-a", "rev", generation)
                .unwrap();
            assert_eq!(platform.room("host", &id).unwrap()["replay"]["votes"], 1);
        }
        platform
            .update_worker(
                &id,
                WorkerSnapshot {
                    phase: PREPARING.into(),
                    ..WorkerSnapshot::default()
                },
            )
            .unwrap();
        let expected = if vote_replay { "level-a" } else { "level-b" };
        assert_eq!(
            platform.room("host", &id).unwrap()["room"]["playlist"][0]["id"],
            expected
        );
    }
}

#[test]
fn ballot_winner_is_dispatched_when_the_worker_rotates() {
    let maps = [map("level-a"), map("level-b")];
    let mut platform = Platform::new(TestWorkers::default(), maps.clone(), 4);
    let room = platform
        .create_room(
            "host",
            RoomSettings {
                playlist: maps.to_vec(),
                ..settings()
            },
        )
        .unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    platform
        .update_worker(
            &id,
            WorkerSnapshot {
                phase: RESULTS.into(),
                ..WorkerSnapshot::default()
            },
        )
        .unwrap();
    let generation = platform.room("host", &id).unwrap()["ballot_generation"]
        .as_u64()
        .unwrap();
    platform
        .vote("host", &id, "level-b", "rev", generation)
        .unwrap();
    platform
        .update_worker(
            &id,
            WorkerSnapshot {
                phase: PREPARING.into(),
                ..WorkerSnapshot::default()
            },
        )
        .unwrap();
    let rotated = platform.room("host", &id).unwrap();
    assert_eq!(rotated["room"]["playlist"][0]["id"], "level-b");
}

#[test]
fn private_rooms_require_the_invite_code() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform.create_room("host", settings()).unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    let code = room["join_code"].as_str().unwrap().to_owned();
    assert_eq!(
        platform.join_room("guest", &id, false).unwrap_err().status,
        404
    );
    platform.join_code("guest", &code).unwrap();
}

#[test]
fn room_and_party_invites_are_unique_and_case_insensitive() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform.create_room("host", settings()).unwrap();
    let other_room = platform.create_room("host-two", settings()).unwrap();
    let party = platform.create_party("leader").unwrap();
    let codes = [
        room["join_code"].as_str().unwrap(),
        other_room["join_code"].as_str().unwrap(),
        party["invite_code"].as_str().unwrap(),
    ];
    assert!(
        codes
            .iter()
            .all(|code| { code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_hexdigit()) })
    );
    assert_eq!(
        codes
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3
    );
    platform
        .join_code("guest", &codes[0].to_ascii_lowercase())
        .unwrap();
    platform
        .join_party("party-guest", &codes[2].to_ascii_lowercase())
        .unwrap();
}

#[test]
fn reconnect_replaces_the_unconsumed_admission_reservation() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform.create_room("host", settings()).unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();
    let first = platform.reservation_claims(&id, "host").unwrap();

    platform.reconnect("host", &id).unwrap();
    let replacement = platform.reservation_claims(&id, "host").unwrap();

    assert_ne!(first.nonce, replacement.nonce);
    assert_eq!(platform.confirm_admission(&first).unwrap_err().status, 403);
    platform.confirm_admission(&replacement).unwrap();
}

#[test]
fn me_and_logout_keep_room_and_party_membership_consistent() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let party = platform.create_party("host").unwrap();
    let code = party["invite_code"].as_str().unwrap().to_owned();
    platform.join_party("guest", &code).unwrap();
    platform.set_party_ready("guest", true).unwrap();
    let room = platform.create_room("host", settings()).unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();

    let me = platform.me("host").unwrap();
    assert_eq!(me["room"]["id"], id);
    assert_eq!(me["party"]["leader"], "host");
    assert!(me["admission_token"].as_str().is_some());
    platform.logout("host");

    assert!(platform.me("host").unwrap()["room"].is_null());
    assert_eq!(platform.me("guest").unwrap()["party"]["leader"], "guest");
}

#[test]
fn tick_prunes_an_expired_unadmitted_reservation() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 4);
    let room = platform.create_room("host", settings()).unwrap();
    let id = room["room"]["id"].as_str().unwrap().to_owned();

    platform.tick(SystemTime::now() + Duration::from_secs(61));

    assert_eq!(platform.room("host", &id).unwrap_err().status, 404);
}

#[test]
fn quick_play_reports_create_join_and_queued_http_outcomes() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 2);
    let created = platform.quick_play_outcome("host", "retry").unwrap();
    assert_eq!(created.status, 201);
    let room_id = created.value["room"]["id"].as_str().unwrap().to_owned();

    let joined = platform.quick_play_outcome("guest", "retry").unwrap();
    assert_eq!(joined.status, 200);
    assert_eq!(joined.value["room"]["id"], room_id);

    let mut full = Platform::new(TestWorkers::default(), [map("level1-01")], 1);
    let occupied = full.create_room("host", settings()).unwrap();
    let occupied_id = occupied["room"]["id"].as_str().unwrap().to_owned();
    full.update_worker(
        &occupied_id,
        WorkerSnapshot {
            phase: PREPARING.into(),
            ..WorkerSnapshot::default()
        },
    )
    .unwrap();
    let queued = full.quick_play_outcome("guest", "retry").unwrap();
    assert_eq!(queued.status, 202);
    assert_eq!(queued.value["status"], "queued");
    assert_eq!(full.cancel_quick_play("guest")["cancelled"], true);
}

#[test]
fn quick_play_moves_an_entire_ready_party_into_a_new_room() {
    let mut platform = Platform::new(TestWorkers::default(), [map("level1-01")], 2);
    let party = platform.create_party("host").unwrap();
    platform
        .join_party("guest", party["invite_code"].as_str().unwrap())
        .unwrap();
    platform.set_party_ready("guest", true).unwrap();

    let outcome = platform.quick_play_outcome("host", "retry").unwrap();
    assert_eq!(outcome.status, 201);
    assert_eq!(outcome.value["members"].as_array().unwrap().len(), 2);
    assert_eq!(
        platform.me("guest").unwrap()["room"]["id"],
        outcome.value["room"]["id"]
    );
}
