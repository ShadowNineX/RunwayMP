use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

#[test]
fn results_membership_uses_authoritative_ballot_counts_and_clears_them_next_round() {
    let (mut menu, mut network) = coordinator();
    let mut response = json!({
        "room":{"id":"room-1","name":"Campaign","phase":"results"},
        "ballot_generation":17,
        "own_vote":"level1-02@rev",
        "ballot":[
            {"id":"level1-03","revision":"rev","display_name":"1-03","votes":0},
            {"id":"level1-02","revision":"rev","display_name":"1-02","votes":2}
        ]
    });
    menu.set_membership(&mut network, &response, "me");
    assert_eq!(menu.ballot_generation, 17);
    assert_eq!(menu.view.ballot[0].id, "level1-03@rev");
    assert!(!menu.view.ballot[0].selected);
    assert_eq!(menu.view.ballot[1].votes, 2);
    assert!(menu.view.ballot[1].selected);
    response["room"]["phase"] = json!("preparing");
    menu.set_membership(&mut network, &response, "me");
    assert_eq!(menu.ballot_generation, 0);
    assert!(menu.view.ballot.is_empty());
}

#[test]
fn invalid_ballot_does_not_expose_duplicate_maps_or_unbounded_results() {
    let item = json!({"id":"level1-01","revision":"r","display_name":"1-01","votes":0});
    let mut duplicate = item.clone();
    duplicate["revision"] = json!("another-revision");
    assert!(
        room_ballot(&json!({"ballot_generation":1,"ballot":[item.clone(), duplicate]})).is_none()
    );
    assert!(room_ballot(&json!({"ballot_generation":0,"ballot":[item.clone()]})).is_none());
    assert!(room_ballot(&json!({"ballot_generation":1,"ballot":vec![item;7]})).is_none());
}

fn coordinator() -> (MenuManager, NetworkManager) {
    let mut menu = MenuManager::new(PathBuf::from("build/menu-tests"));
    menu.view.open = true;
    menu.authenticated = true;
    menu.player_id = "local-player".into();
    (menu, NetworkManager::new())
}

#[test]
fn background_responses_keep_the_scheduled_poll_while_mutations_reconcile_immediately() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (request_tx, request_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 2048];
        let count = stream.read(&mut request).unwrap();
        request_tx
            .send(
                String::from_utf8_lossy(&request[..count])
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned(),
            )
            .unwrap();
        release_rx.recv().unwrap();
        stream
            .write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
    });

    let (mut menu, mut network) = coordinator();
    menu.authenticated = false;
    assert!(menu.identity.begin_local_dev("local-player".into()));
    menu.platform
        .open(format!("http://{address}"), true)
        .unwrap();
    menu.response(
        &mut network,
        "auth".into(),
        200,
        json!({"access_token":"token","player_id":"local-player"}).to_string(),
        String::new(),
        menu.platform.generation(),
    );

    let scheduled_poll = menu.next_poll;
    assert!(scheduled_poll > Instant::now());
    menu.update(&mut network, false);
    assert!(
        menu.view.error.is_empty(),
        "an immediate poll retried directory/me while their first requests were pending"
    );
    assert_eq!(
        request_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        "GET /v1/catalog?offset=0&limit=128 HTTP/1.1"
    );

    let snapshot = "a".repeat(64);
    let first_catalog_page = json!({
        "maps": (0..128)
            .map(|index| json!({"id":format!("map-{index}"),"revision":"1","display_name":format!("Map {index}")}))
            .collect::<Vec<_>>(),
        "next_offset":128,
        "total":129,
        "snapshot":snapshot.clone()
    });
    menu.response(
        &mut network,
        "catalog:0".into(),
        200,
        first_catalog_page.to_string(),
        String::new(),
        menu.platform.generation(),
    );
    menu.response(
        &mut network,
        "catalog:128".into(),
        200,
        json!({
            "maps":[{"id":"map-128","revision":"1","display_name":"Map 128"}],
            "next_offset":null,
            "total":129,
            "snapshot":snapshot
        })
        .to_string(),
        String::new(),
        menu.platform.generation(),
    );
    menu.response(
        &mut network,
        "directory".into(),
        200,
        json!({"rooms":[]}).to_string(),
        String::new(),
        menu.platform.generation(),
    );
    menu.response(
        &mut network,
        "me".into(),
        200,
        "{}".into(),
        String::new(),
        menu.platform.generation(),
    );
    assert_eq!(menu.next_poll, scheduled_poll);

    menu.response(
        &mut network,
        "join".into(),
        200,
        "{}".into(),
        String::new(),
        menu.platform.generation(),
    );
    assert!(menu.next_poll <= Instant::now());

    release_tx.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn expired_poll_skips_active_and_queued_background_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (request_tx, request_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 2048];
        let count = stream.read(&mut request).unwrap();
        request_tx
            .send(
                String::from_utf8_lossy(&request[..count])
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned(),
            )
            .unwrap();
        release_rx.recv().unwrap();
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\n{\"rooms\":[]}",
            )
            .unwrap();
    });

    let (mut menu, mut network) = coordinator();
    menu.platform
        .open(format!("http://{address}"), true)
        .unwrap();
    menu.refresh(false);
    assert_eq!(
        request_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        "GET /v1/directory HTTP/1.1"
    );
    assert!(menu.platform.is_pending("directory"));
    assert!(menu.platform.is_pending("me"));

    menu.next_poll = Instant::now();
    menu.update(&mut network, false);
    let error = menu.view.error.clone();
    release_tx.send(()).unwrap();
    server.join().unwrap();
    assert!(
        error.is_empty(),
        "expired background polling retried an active or queued request: {error}"
    );
}

#[test]
fn stale_and_malformed_responses_cannot_replace_membership() {
    let (mut menu, mut network) = coordinator();
    menu.room_id = "existing-room".into();
    menu.mutating = true;
    menu.response(
        &mut network,
        "join".into(),
        200,
        "{}".into(),
        String::new(),
        menu.platform.generation().wrapping_add(1),
    );
    assert_eq!(menu.room_id, "existing-room");
    assert!(menu.mutating);
    menu.response(
        &mut network,
        "join".into(),
        200,
        "{broken".into(),
        String::new(),
        menu.platform.generation(),
    );
    assert_eq!(menu.room_id, "existing-room");
    assert!(!menu.mutating);
    assert_eq!(menu.view.error, "The service returned an invalid response.");
}

#[test]
fn ready_intent_survives_other_room_responses_until_me_reconciles() {
    let (mut menu, mut network) = coordinator();
    let room = json!({"room":{"id":"room-1","name":"Race","phase":"waiting","players":1,"capacity":8},"owner_id":"local-player","can_start":true});
    menu.view.lobby.ready = true;
    menu.set_membership(&mut network, &room, "settings");
    assert!(menu.view.lobby.ready);
    assert!(menu.view.lobby.can_start);
    let mut me = room;
    me["own_ready"] = Json::Bool(false);
    menu.set_membership(&mut network, &me, "me");
    assert!(!menu.view.lobby.ready);
}

#[test]
fn joining_a_room_uses_the_server_ready_state_for_the_new_membership() {
    let (mut menu, mut network) = coordinator();
    menu.view.lobby.ready = false;
    let joined = json!({
        "room":{"id":"room-joined","name":"Race","phase":"waiting","players":2,"capacity":8},
        "owner_id":"other-player",
        "own_ready":true
    });

    menu.set_membership(&mut network, &joined, "join");

    assert!(menu.view.lobby.ready);
    assert_eq!(menu.room_id, "room-joined");
}

#[test]
fn membership_projects_the_authoritative_lobby_roster() {
    let (mut menu, mut network) = coordinator();
    let response = json!({
        "room":{"id":"room-1","name":"Race","phase":"waiting","players":3,"capacity":8},
        "owner_id":"host-player",
        "own_ready":false,
        "members":[
            {"player_id":"host-player","display_name":"Host Pilot","lobby_ready":true,"admitted":true},
            {"player_id":"local-player","display_name":"Local Pilot","lobby_ready":false,"admitted":true},
            {"player_id":"joining-player","display_name":"Joining Pilot","lobby_ready":false,"admitted":false}
        ]
    });

    menu.set_membership(&mut network, &response, "join");

    assert_eq!(menu.view.lobby.members.len(), 3);
    assert!(menu.view.lobby.members[0].host);
    assert!(menu.view.lobby.members[0].ready);
    assert!(menu.view.lobby.members[1].local);
    assert!(!menu.view.lobby.members[1].ready);
    assert!(!menu.view.lobby.members[2].admitted);
}

#[test]
fn malformed_roster_does_not_replace_the_last_valid_members() {
    let previous = vec![LobbyMember {
        display_name: "Existing Pilot".into(),
        ready: true,
        admitted: true,
        ..LobbyMember::default()
    }];
    let (mut menu, mut network) = coordinator();
    menu.room_id = "room-1".into();
    menu.view.lobby.members = previous.clone();
    let response = json!({
        "room":{"id":"room-1","name":"Race","phase":"waiting","players":1,"capacity":8},
        "owner_id":"host-player",
        "members":[{"player_id":"host-player","display_name":"","lobby_ready":true,"admitted":true}]
    });

    menu.set_membership(&mut network, &response, "settings");

    assert_eq!(menu.view.lobby.members, previous);
}

#[test]
fn same_room_settings_response_preserves_a_pending_ready_choice() {
    let (mut menu, mut network) = coordinator();
    menu.room_id = "room-1".into();
    menu.view.lobby.ready = true;
    let settings = json!({
        "room":{"id":"room-1","name":"Race","phase":"waiting","players":1,"capacity":8},
        "owner_id":"local-player",
        "own_ready":false
    });

    menu.set_membership(&mut network, &settings, "settings");

    assert!(menu.view.lobby.ready);
}

#[test]
fn one_life_race_status_keeps_the_current_spectator_target_visible() {
    assert_eq!(
        one_life_race_status(
            "Spectating Pixelpilot · Player view · F Camera · R Next player",
            true,
            false
        ),
        Some("Spectating Pixelpilot · Player view · F Camera · R Next player".into())
    );
    assert_eq!(
        one_life_race_status("Loading the selected map…", true, false),
        Some("Eliminated · Waiting for the race camera".into())
    );
    assert_eq!(
        one_life_race_status("", false, true),
        Some("Finished · Waiting for the round to end.".into())
    );
}

#[test]
fn voting_status_shows_the_authoritative_phase_deadline() {
    assert_eq!(
        voting_status(true, 29.2),
        "Vote for the next approved map · 30 s remaining"
    );
    assert_eq!(
        voting_status(true, -5.0),
        "Vote for the next approved map · 0 s remaining"
    );
    assert_eq!(
        voting_status(false, 30.0),
        "Vote for the next approved map · Synchronizing vote timer…"
    );
}

#[test]
fn custom_round_limit_accepts_only_the_shared_choices_and_cycles() {
    assert_eq!(round_limit_minutes(&json!({"round_limit_minutes": 0})), 0);
    assert_eq!(round_limit_minutes(&json!({"round_limit_minutes": 3})), 3);
    assert_eq!(round_limit_minutes(&json!({"round_limit_minutes": 4})), 0);
    assert_eq!(next_round_limit(0), 1);
    assert_eq!(next_round_limit(3), 5);
    assert_eq!(next_round_limit(10), 0);
}

#[test]
fn game_ready_keeps_a_compact_overlay_without_a_native_stopwatch() {
    assert!(compact_gameplay_overlay(2, true));
    assert!(compact_gameplay_overlay(5, true));
    assert!(!compact_gameplay_overlay(2, false));
    assert!(!compact_gameplay_overlay(6, true));
}

#[test]
fn round_timer_is_hidden_when_the_custom_limit_is_off() {
    assert_eq!(configured_round_time(0, true, 90.0), None);
    assert_eq!(configured_round_time(3, false, 90.0), None);
    assert_eq!(configured_round_time(3, true, 90.0), Some(90.0));
}

#[test]
fn racing_overlay_uses_only_native_time_or_actionable_status() {
    assert_eq!(
        racing_overlay_status(true, "Racing", Some(62.345), Some(117.65)),
        ("01:02.345 · 1:58 left".into(), true)
    );
    assert_eq!(
        racing_overlay_status(true, "Loading remote cars", None, Some(0.1)),
        ("0:01 left".into(), true)
    );
    assert_eq!(
        racing_overlay_status(
            true,
            "Waiting for the server to reset the car",
            Some(10.0),
            Some(50.0)
        ),
        ("Respawning… · 0:50 left".into(), false)
    );
    assert_eq!(append_round_time(String::new(), Some(-1.0)), "0:00 left");
    assert_eq!(
        racing_overlay_status(true, "Confirming finish…", None, None),
        ("Confirming finish…".into(), false)
    );
    assert_eq!(
        racing_overlay_status(false, "Racing", Some(62.345), None),
        ("Waiting for race synchronization…".into(), false)
    );
}

#[test]
fn expired_session_revokes_content_and_lobby_state() {
    let (mut menu, mut network) = coordinator();
    menu.room_id = "room-1".into();
    menu.worker_id = "worker-1".into();
    menu.view.lobby.active = true;
    menu.view.party.active = true;
    menu.queued = true;
    menu.approved_metadata.content_verified = true;
    let generation = menu.content_generation;
    menu.response(
        &mut network,
        "me".into(),
        401,
        "{\"error\":\"expired\"}".into(),
        String::new(),
        menu.platform.generation(),
    );
    assert!(!menu.authenticated);
    assert!(!menu.view.lobby.active && !menu.view.party.active && !menu.queued);
    assert!(menu.room_id.is_empty() && menu.worker_id.is_empty());
    assert!(!menu.approved_metadata.content_verified);
    assert_ne!(menu.content_generation, generation);
}

#[test]
fn native_main_menu_leaves_even_if_the_overlay_has_not_rendered() {
    let (mut menu, mut network) = coordinator();
    menu.room_id = "room-1".into();
    assert!(!menu.native.view().open);

    menu.leave_for_native_main_menu(&mut network);

    assert!(!menu.view.open);
    assert!(!menu.authenticated);
    assert!(menu.room_id.is_empty());
    assert!(!network.is_active());
}

#[test]
fn integration_fault_closes_ui_and_blocks_reopening() {
    let (mut menu, mut network) = coordinator();
    menu.report_fault("Restart Neodash.");
    assert!(!menu.view.open);
    assert!(!menu.view.actions_available);
    menu.action(&mut network, Action::new(ActionKind::OpenMultiplayer));
    assert!(!menu.on_event(Object(123), "Clicked"));
    menu.update(&mut network, false);
    assert_eq!(menu.view.error, "Restart Neodash.");
    assert!(!menu.view.open);
}

#[test]
fn worker_admission_requires_bounded_identity_endpoint_and_token() {
    let valid = json!({"room":{"worker":{"instance_id":"worker-1","ip":"127.0.0.1","port":27015}},"admission_token":"signed-token"});
    let assignment = worker_assignment(&valid).unwrap();
    assert_eq!(assignment.port, 27015);
    assert_eq!(assignment.token, "signed-token");
    let mut boundary = valid.clone();
    boundary["admission_token"] = json!("a".repeat(crate::protocol::MAX_ADMISSION_TOKEN_BYTES));
    assert!(worker_assignment(&boundary).is_some());
    boundary["admission_token"] = json!("a".repeat(crate::protocol::MAX_ADMISSION_TOKEN_BYTES + 1));
    assert!(worker_assignment(&boundary).is_none());
    for (path, value) in [
        ("/room/worker/port", json!(65536)),
        ("/room/worker/instance_id", json!("../worker")),
        ("/admission_token", json!("")),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(worker_assignment(&invalid).is_none());
    }
}

#[test]
fn confirmed_room_closure_clears_content_but_pending_mutation_preserves_it() {
    let (mut menu, mut network) = coordinator();
    menu.room_id = "room-1".into();
    menu.mutating = true;
    menu.set_membership(&mut network, &json!({}), "me");
    assert_eq!(menu.room_id, "room-1");
    menu.mutating = false;
    menu.set_membership(&mut network, &json!({}), "me");
    assert!(menu.room_id.is_empty());
    assert_eq!(menu.view.screen, Screen::Browser);
}

#[test]
fn membership_worker_migration_replaces_an_active_relay_connection() {
    let (mut menu, mut network) = coordinator();
    assert!(network.initialize("127.0.0.1", 27015, "", "old-admission"));
    menu.worker_id = "worker-old".into();
    let response = json!({
        "room": {
            "id": "room-1",
            "name": "Race",
            "phase": "waiting",
            "players": 1,
            "capacity": 8,
            "worker": {"instance_id": "worker-new", "ip": "127.0.0.1", "port": 27016}
        },
        "owner_id": "local-player",
        "own_ready": true,
        "admission_token": "new-admission"
    });
    menu.set_membership(&mut network, &response, "me");
    assert_eq!(menu.worker_id, "worker-new");
    assert!(network.is_active());
    assert!(network.is_managed_match());
    assert!(menu.view.lobby.ready);
}

#[test]
fn malformed_catalog_page_preserves_existing_approved_maps() {
    let (mut menu, _) = coordinator();
    menu.catalog.insert(
        "map-1@rev-1".into(),
        CatalogMap {
            id: "map-1".into(),
            revision: "rev-1".into(),
        },
    );
    menu.view.maps.push(Map {
        id: "map-1@rev-1".into(),
        name: "Existing map".into(),
    });
    assert!(!menu.stage_catalog_page("catalog:0", &json!({})));
    assert_eq!(menu.catalog.len(), 1);
    assert_eq!(menu.view.maps[0].name, "Existing map");
}

#[test]
fn content_http_permission_requires_a_literal_loopback_master() {
    assert!(is_loopback_http("http://127.0.0.1:8080"));
    assert!(is_loopback_http("http://[::1]:8080"));
    assert!(!is_loopback_http("http://localhost:8080"));
    assert!(!is_loopback_http("http://192.168.1.2:8080"));
    assert!(!is_loopback_http("https://127.0.0.1:8080"));
}

#[test]
fn catalog_paging_commits_only_after_all_pages_and_keeps_last_snapshot_on_failure() {
    let (mut menu, _) = coordinator();
    menu.catalog.insert(
        "old@1".into(),
        CatalogMap {
            id: "old".into(),
            revision: "1".into(),
        },
    );
    menu.view.maps.push(Map {
        id: "old@1".into(),
        name: "Old map".into(),
    });
    assert!(menu.platform.open("http://127.0.0.1".into(), true).is_ok());
    let snapshot = "a".repeat(64);
    let first = json!({
        "maps": (0..128).map(|index| json!({"id":format!("map-{index}"),"revision":"1","display_name":format!("Map {index}")})).collect::<Vec<_>>(),
        "next_offset":128,"total":129,"snapshot":snapshot.clone()
    });
    assert!(menu.stage_catalog_page("catalog:0", &first));
    assert_eq!(
        menu.catalog.len(),
        1,
        "partial catalog replaced the last good snapshot"
    );
    assert!(!menu.stage_catalog_page(
        "catalog:128",
        &json!({"maps":[],"next_offset":null,"total":129,"snapshot":"b".repeat(64)})
    ));
    menu.clear_catalog_staging();
    // Production catalog failures arrive after the worker has completed and
    // released the page tag. This direct staging test models that boundary.
    menu.platform.cancel_pending();
    assert_eq!(menu.catalog.len(), 1);
    assert_eq!(menu.view.maps[0].id, "old@1");

    assert!(menu.stage_catalog_page("catalog:0", &first));
    let last = json!({"maps":[{"id":"map-128","revision":"1","display_name":"Map 128"}],"next_offset":null,"total":129,"snapshot":snapshot});
    assert!(menu.stage_catalog_page("catalog:128", &last));
    assert_eq!(menu.catalog.len(), 129);
    assert!(menu.catalog.contains_key("map-128@1"));
    assert!(menu.view.maps.iter().any(|map| map.id == "map-128@1"));
    menu.platform.close();
}

#[test]
fn invalid_directory_shape_preserves_visible_rooms() {
    let (mut menu, _) = coordinator();
    menu.view.rooms.push(Room {
        id: "room-1".into(),
        name: "Existing room".into(),
        ..Room::default()
    });
    assert!(!menu.set_directory(&json!({})));
    assert_eq!(menu.view.rooms.len(), 1);
    assert_eq!(menu.view.rooms[0].name, "Existing room");
}

#[test]
fn refresh_reconnects_an_inactive_room_after_a_failed_leave() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (path_tx, path_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 2048];
        let count = stream.read(&mut request).unwrap();
        let first_line = String::from_utf8_lossy(&request[..count])
            .lines()
            .next()
            .unwrap()
            .to_owned();
        path_tx.send(first_line).unwrap();
        stream
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let (mut menu, mut network) = coordinator();
    menu.room_id = "room-1".into();
    menu.platform
        .open(format!("http://{address}"), true)
        .unwrap();
    menu.action(&mut network, Action::new(ActionKind::Refresh));
    let request = path_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(request, "POST /v1/rooms/room-1/reconnect HTTP/1.1");
    server.join().unwrap();
}
