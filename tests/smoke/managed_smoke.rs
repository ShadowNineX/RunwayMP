//! Managed-match interoperability smoke for the production Rust ENet client.
//! Pass the Rust operator executable as this program's only argument. The
//! fixture uses the real signer, worker bootstrap, and
//! worker-to-master admission confirmation; simulated native readiness is the
//! only game-dependent step.
use runwaymp::network::{ApprovedMapMetadata, NetworkManager};
use runwaymp::protocol::{CameraPose, Rot, SpawnGrantPacket, Vec3, VehicleAnimation};
use serde::Deserialize;
use std::{
    env, fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const STEP: Duration = Duration::from_millis(2);

struct Fixture {
    ip: String,
    port: u16,
    host_token: String,
    guest_token: String,
    platform_url: String,
    host_session: String,
    guest_session: String,
    room_id: String,
    #[cfg(feature = "dev-tools")]
    dev_tools: bool,
}

struct FixtureProcess {
    child: Child,
    root: PathBuf,
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for name in ["catalog.json", "admission.key"] {
            let _ = fs::remove_file(self.root.join(name));
        }
        let _ = fs::remove_dir(&self.root);
    }
}

fn require(value: bool, message: &str) {
    assert!(value, "{message}");
}

fn advance(host: &mut NetworkManager, guest: &mut NetworkManager) {
    host.update(|_| {}, |_| {});
    guest.update(|_| {}, |_| {});
    thread::sleep(STEP);
}

fn advance_three(
    host: &mut NetworkManager,
    guest: &mut NetworkManager,
    late_joiner: &mut NetworkManager,
) {
    host.update(|_| {}, |_| {});
    guest.update(|_| {}, |_| {});
    late_joiner.update(|_| {}, |_| {});
    thread::sleep(STEP);
}

fn send_spawn_pose(client: &mut NetworkManager, grant: SpawnGrantPacket) {
    client.send_local_transform(
        grant.map_epoch,
        grant.origin_x,
        grant.origin_y,
        grant.origin_z,
        grant.pos_x,
        grant.pos_y,
        grant.pos_z,
        grant.pitch,
        grant.yaw,
        grant.roll,
        -1.,
        VehicleAnimation::default(),
    );
}

fn wait_for<F>(host: &mut NetworkManager, guest: &mut NetworkManager, message: &str, ready: F)
where
    F: Fn(&NetworkManager, &NetworkManager) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(12);
    while !ready(host, guest) && Instant::now() < deadline {
        advance(host, guest);
    }
    require(ready(host, guest), message);
}

fn verified_map() -> ApprovedMapMetadata {
    ApprovedMapMetadata {
        id: "level1-01".into(),
        revision: "smoke".into(),
        content_verified: true,
        start_anchor_verified: true,
        finish_hook_supported: true,
        ..ApprovedMapMetadata::default()
    }
}

fn vote_and_start_next_map(
    fixture: &Fixture,
    host: &mut NetworkManager,
    guest: &mut NetworkManager,
) {
    use serde_json::json;
    const NEXT_MAP: &str = "level1-02";
    let path = format!("/v1/rooms/{}", fixture.room_id);
    let room = |session: &str| {
        let response = platform_request(fixture, "GET", &path, session, "");
        require(response.starts_with(b"HTTP/1.1 200"), "read current room");
        response_json(&response)
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let host_ballot = loop {
        let view = room(&fixture.host_session);
        if view["ballot_generation"].as_u64().is_some_and(|id| id > 0) {
            break view;
        }
        require(Instant::now() < deadline, "master opens the result ballot");
        advance(host, guest);
    };
    let guest_ballot = room(&fixture.guest_session);
    require(
        host_ballot["ballot"] == guest_ballot["ballot"]
            && host_ballot["ballot_generation"] == guest_ballot["ballot_generation"]
            && host_ballot["ballot"][0]["id"] == NEXT_MAP
            && host_ballot["replay"]["id"] == "level1-01",
        "host and guest see the same next map and replay choices",
    );
    let vote_path = format!("{path}/vote");
    let generation = host_ballot["ballot_generation"].as_u64().unwrap();
    for (session, map) in [
        (&fixture.host_session, "level1-01"),
        (&fixture.guest_session, NEXT_MAP),
        (&fixture.host_session, NEXT_MAP),
    ] {
        let body = json!({"id":map,"revision":"smoke","ballot_generation":generation});
        let response = platform_request(fixture, "POST", &vote_path, session, &body.to_string());
        require(
            response.starts_with(b"HTTP/1.1 202"),
            "master records the current vote",
        );
    }
    let voted = room(&fixture.guest_session);
    require(
        voted["ballot"][0]["votes"] == 2 && voted["replay"]["votes"] == 0,
        "a changed vote is reflected for other clients",
    );

    let previous_epoch = host.get_session_epoch();
    let previous_round = host.round_id();
    let deadline = Instant::now() + Duration::from_secs(36);
    loop {
        advance(host, guest);
        if host.match_phase() == 0
            && guest.match_phase() == 0
            && host.get_session_map() == NEXT_MAP
            && guest.get_session_map() == NEXT_MAP
        {
            break;
        }
        require(
            Instant::now() < deadline,
            "both clients receive the winning map after Results",
        );
    }
    require(
        host.get_session_epoch() > previous_epoch
            && host.get_session_epoch() == guest.get_session_epoch()
            && host.spawn_generation() == 0
            && guest.spawn_generation() == 0,
        "vote rotation invalidates previous spawn authority on both clients",
    );
    require(
        room(&fixture.host_session)["room"]["playlist"][0]["id"] == NEXT_MAP,
        "HTTP lobby and ENet worker agree on the winning map",
    );
    start_match(fixture);
    wait_for(host, guest, "second round enters Loading", |host, guest| {
        host.match_phase() == 2 && guest.match_phase() == 2
    });
    for client in [&mut *host, &mut *guest] {
        client.set_approved_map(ApprovedMapMetadata {
            id: NEXT_MAP.into(),
            ..verified_map()
        });
        client.set_ready_intent(true);
        require(
            client.report_native_ready(),
            "second-round native-ready enqueue",
        );
    }
    let both_racing = |host: &NetworkManager, guest: &NetworkManager| {
        host.start_allowed()
            && guest.start_allowed()
            && host.round_id() > previous_round
            && host.round_id() == guest.round_id()
            && host.spawn_generation() == 1
            && guest.spawn_generation() == 1
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    while !both_racing(host, guest) && Instant::now() < deadline {
        advance(host, guest);
    }
    if !both_racing(host, guest) {
        let describe = |client: &NetworkManager| {
            format!(
                "phase={} epoch={} round={} spawn={} clock={} terminal={} player={} count={}",
                client.match_phase(),
                client.get_session_epoch(),
                client.round_id(),
                client.spawn_generation(),
                client.clock_ready(),
                client.local_round_complete(),
                client.get_local_player_id(),
                client.get_player_count(),
            )
        };
        panic!(
            "second-round grants after round {previous_round}: host [{}], guest [{}], room {}",
            describe(host),
            describe(guest),
            room(&fixture.host_session)["room"],
        );
    }
}

fn start_fixture(
    path: &str,
    mode: &str,
    allow_join_in_progress: bool,
) -> (FixtureProcess, Fixture) {
    use serde_json::json;
    let serial = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = env::temp_dir().join(format!("runwaymp-smoke-{}-{serial}", std::process::id()));
    fs::create_dir(&root).expect("create private fixture directory");
    let catalog = root.join("catalog.json");
    let key = root.join("admission.key");
    let mut maps = vec![
        json!({"id":"level1-01","revision":"smoke","display_name":"Smoke",
        "modes":["retry","one_life"],"start":[0,0,0],"finish_min":[-1000,-1000,-1000],"finish_max":[1000,1000,1000]}),
    ];
    let mut playlist = vec![json!({"id":"level1-01","revision":"smoke"})];
    if mode == "retry" {
        maps.push(json!({"id":"level1-02","revision":"smoke","display_name":"Next smoke",
            "modes":["retry"],"start":[0,0,0],"finish_min":[-1000,-1000,-1000],"finish_max":[1000,1000,1000]}));
        playlist.push(json!({"id":"level1-02","revision":"smoke"}));
    }
    fs::write(&catalog, json!(maps).to_string()).unwrap();
    fs::write(&key, b"isolated-loopback-smoke-signing-fixture-key").unwrap();
    let http_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let port = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{http_port}");
    let child = Command::new(path)
        .args([
            "--config=",
            "--role",
            "master",
            "--http-address",
            &address,
            "--advertise-host",
            "127.0.0.1",
            "--worker-base-port",
            &port.to_string(),
            "--max-rooms",
            "1",
            "--local-dev-auth",
        ])
        .arg("--catalog")
        .arg(&catalog)
        .arg("--admission-key-file")
        .arg(&key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start Rust managed operator fixture");
    let process = FixtureProcess { child, root };
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(response) = request(&address, "GET", "/v1/catalog", "", "")
            && response.starts_with(b"HTTP/1.1 200")
        {
            break;
        }
        require(
            Instant::now() < deadline,
            "Rust operator catalog did not become ready",
        );
        thread::sleep(Duration::from_millis(20));
    }
    let call = |method: &str, path: &str, session: &str, body: serde_json::Value, expected: u16| {
        let response = request(&address, method, path, session, &body.to_string()).unwrap();
        require(
            response.starts_with(format!("HTTP/1.1 {expected}").as_bytes()),
            path,
        );
        response_json(&response)
    };
    let auth = |player| {
        let ticket: String = format!("runwaymp-local:{player}:123:456")
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect();
        call(
            "POST",
            "/v1/auth",
            "",
            json!({"steam_id":player,"ticket":ticket}),
            200,
        )
    };
    let host_auth = auth("local-host");
    let guest_auth = auth("local-guest");
    let host_session = host_auth["access_token"].as_str().unwrap().to_owned();
    let guest_session = guest_auth["access_token"].as_str().unwrap().to_owned();
    let host = call(
        "POST",
        "/v1/rooms",
        &host_session,
        json!({"name":"Rust smoke","public":true,"mode":mode,
        "allow_join_in_progress":allow_join_in_progress,
        "playlist":playlist}),
        201,
    );
    let room_id = host["room"]["id"].as_str().unwrap().to_owned();
    let host_token = host["admission_token"].as_str().unwrap().to_owned();
    let guest = call(
        "POST",
        &format!("/v1/rooms/{room_id}/join"),
        &guest_session,
        json!({}),
        200,
    );
    let guest_token = guest["admission_token"].as_str().unwrap().to_owned();
    let settings_path = format!("/v1/rooms/{room_id}/settings");
    let mut settings = json!({"name":"Rust smoke","public":true,"mode":mode,
        "deleter_enabled":false,"allow_join_in_progress":allow_join_in_progress,
        "playlist":playlist});
    call("PUT", &settings_path, &guest_session, settings.clone(), 403);
    let changed = call("PUT", &settings_path, &host_session, settings.clone(), 200);
    require(
        changed["room"]["deleter_enabled"] == false,
        "host disabled the Deleter",
    );
    settings.as_object_mut().unwrap().remove("deleter_enabled");
    let changed = call("PUT", &settings_path, &host_session, settings, 200);
    require(
        changed["room"]["deleter_enabled"] == false,
        "older settings request preserves the Deleter choice",
    );
    for session in [&host_session, &guest_session]
        .into_iter()
        .filter(|_| mode == "one_life")
    {
        call(
            "POST",
            &format!("/v1/rooms/{room_id}/ready"),
            session,
            json!({"ready":true}),
            202,
        );
    }
    (
        process,
        Fixture {
            ip: "127.0.0.1".into(),
            port,
            host_token,
            guest_token,
            platform_url: format!("http://{address}"),
            host_session,
            guest_session,
            room_id,
            #[cfg(feature = "dev-tools")]
            dev_tools: host_auth["dev_tools"] == true,
        },
    )
}

fn platform_post(fixture: &Fixture, session: &str, path: &str) -> Vec<u8> {
    platform_request(fixture, "POST", path, session, "{}")
}

fn platform_request(
    fixture: &Fixture,
    method: &str,
    path: &str,
    session: &str,
    body: &str,
) -> Vec<u8> {
    let parsed = url::Url::parse(&fixture.platform_url).expect("fixture platform URL");
    let host = parsed.host_str().expect("fixture platform host");
    let port = parsed
        .port_or_known_default()
        .expect("fixture platform port");
    request(&format!("{host}:{port}"), method, path, session, body).expect("fixture request")
}

fn room_member_name(fixture: &Fixture, session: &str, player_id: &str) -> Option<String> {
    let response = platform_request(
        fixture,
        "GET",
        &format!("/v1/rooms/{}", fixture.room_id),
        session,
        "",
    );
    if !response.starts_with(b"HTTP/1.1 200") {
        return None;
    }
    response_json(&response)["members"]
        .as_array()?
        .iter()
        .find(|member| member["player_id"] == player_id)
        .and_then(|member| member["display_name"].as_str())
        .map(str::to_owned)
}

fn authenticate(fixture: &Fixture, player: &str) -> String {
    let ticket: String = format!("runwaymp-local:{player}:123:456")
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let body = serde_json::json!({"steam_id":player,"ticket":ticket}).to_string();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let response = platform_request(fixture, "POST", "/v1/auth", "", &body);
        if response.starts_with(b"HTTP/1.1 200") {
            return response_json(&response)["access_token"]
                .as_str()
                .expect("fixture access token")
                .to_owned();
        }
        require(
            response.starts_with(b"HTTP/1.1 429") && Instant::now() < deadline,
            "fixture authentication",
        );
        thread::sleep(Duration::from_millis(150));
    }
}

fn join_token(fixture: &Fixture, session: &str) -> String {
    let response = platform_request(
        fixture,
        "POST",
        &format!("/v1/rooms/{}/join", fixture.room_id),
        session,
        "{}",
    );
    require(response.starts_with(b"HTTP/1.1 200"), "fixture room join");
    response_json(&response)["admission_token"]
        .as_str()
        .expect("fixture admission token")
        .to_owned()
}

fn request(
    address: &str,
    method: &str,
    path: &str,
    session: &str,
    body: &str,
) -> std::io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    Ok(response)
}

fn response_json(response: &[u8]) -> serde_json::Value {
    let split = response
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    serde_json::from_slice(&response[split + 4..]).unwrap()
}

fn start_match(fixture: &Fixture) {
    let path = format!("/v1/rooms/{}/start", fixture.room_id);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let response = platform_post(fixture, &fixture.host_session, &path);
        if response.starts_with(b"HTTP/1.1 202") {
            return;
        }
        require(
            response.starts_with(b"HTTP/1.1 409"),
            "managed start response",
        );
        thread::sleep(Duration::from_millis(125));
    }
    panic!("managed start did not observe both admissions")
}

fn reconnect_token(fixture: &Fixture) -> String {
    let path = format!("/v1/rooms/{}/reconnect", fixture.room_id);
    let response = platform_post(fixture, &fixture.guest_session, &path);
    let split = response
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .expect("fixture HTTP response boundary");
    require(
        response.starts_with(b"HTTP/1.1 200"),
        "managed reconnect response",
    );
    #[derive(Deserialize)]
    struct Reconnect {
        admission_token: String,
    }
    let value: Reconnect =
        serde_json::from_slice(&response[split + 4..]).expect("decode managed reconnect response");
    require(!value.admission_token.is_empty(), "managed reconnect token");
    value.admission_token
}

fn main() {
    let fixture_path = env::args()
        .nth(1)
        .expect("usage: managed_smoke <runwaymp-server.exe>");
    let (_fixture_process, fixture) = start_fixture(&fixture_path, "retry", true);
    let mut host = NetworkManager::new();
    let mut guest = NetworkManager::new();
    require(
        host.initialize(&fixture.ip, fixture.port, "Rust Host", &fixture.host_token),
        "managed host initialization",
    );
    require(
        guest.initialize(
            &fixture.ip,
            fixture.port,
            "Rust Guest",
            &fixture.guest_token,
        ),
        "managed guest initialization",
    );
    wait_for(
        &mut host,
        &mut guest,
        "managed admissions/session",
        |host, guest| {
            host.is_connected()
                && guest.is_connected()
                && host.has_session()
                && guest.has_session()
                && host.is_managed_match()
                && guest.is_managed_match()
                && host.get_session_map() == "level1-01"
                && guest.get_session_map() == "level1-01"
        },
    );
    require(
        !host.is_deleter_enabled() && !guest.is_deleter_enabled(),
        "both clients received the Deleter rule",
    );
    host.set_player_name("Smoke Host");
    let deadline = Instant::now() + Duration::from_secs(4);
    while room_member_name(&fixture, &fixture.host_session, "local-host").as_deref()
        != Some("Smoke Host")
        && Instant::now() < deadline
    {
        advance(&mut host, &mut guest);
    }
    require(
        room_member_name(&fixture, &fixture.host_session, "local-host").as_deref()
            == Some("Smoke Host"),
        "validated ENet display name projects to the HTTP room roster",
    );

    // This deliberately simulates only the native load/anchor/finish-hook
    // verdicts. Actual UObject travel remains a native-game acceptance test.
    host.set_approved_map(verified_map());
    guest.set_approved_map(verified_map());
    host.set_ready_intent(true);
    guest.set_ready_intent(true);
    start_match(&fixture);
    wait_for(
        &mut host,
        &mut guest,
        "owner Start authorizes native map loading on both clients",
        |host, guest| host.match_phase() == 2 && guest.match_phase() == 2,
    );
    require(host.report_native_ready(), "host native-ready enqueue");
    // The first native-ready client must not leave its partner out of staging.
    let wait_for_guest = Instant::now() + Duration::from_millis(200);
    while Instant::now() < wait_for_guest {
        advance(&mut host, &mut guest);
        require(
            host.match_phase() == 2 && guest.match_phase() == 2,
            "still loading while the guest has not reported native-ready",
        );
    }
    require(guest.report_native_ready(), "guest native-ready enqueue");
    wait_for(
        &mut host,
        &mut guest,
        "initial managed staging grants",
        |host, guest| {
            host.match_phase() == 3
                && guest.match_phase() == 3
                && host.spawn_generation() != 0
                && guest.spawn_generation() != 0
        },
    );

    // This is the critical world-replacement case: both sides already hold a
    // staging grant, then lose their finish-hook proof. NativeNotReady must
    // cancel the countdown and make those grants unconsumable.
    host.set_native_finish_hook_supported(false);
    guest.set_native_finish_hook_supported(false);
    wait_for(
        &mut host,
        &mut guest,
        "native readiness revocation cancels staging",
        |host, guest| {
            host.match_phase() < 3
                && guest.match_phase() < 3
                && host.spawn_generation() == 0
                && guest.spawn_generation() == 0
                && !host.start_allowed()
                && !guest.start_allowed()
        },
    );
    require(
        host.take_spawn_grant().is_none() && guest.take_spawn_grant().is_none(),
        "native readiness revocation discarded stale grants",
    );

    // The retained owner start request may now proceed only after both clients
    // have supplied fresh, fully verified native readiness leases.
    host.set_native_finish_hook_supported(true);
    guest.set_native_finish_hook_supported(true);
    require(
        host.report_native_ready(),
        "fresh host native-ready enqueue",
    );
    require(
        guest.report_native_ready(),
        "fresh guest native-ready enqueue",
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    while !(host.spawn_generation() != 0
        && guest.spawn_generation() != 0
        && host.start_allowed()
        && guest.start_allowed())
        && Instant::now() < deadline
    {
        advance(&mut host, &mut guest);
    }
    require(
        host.spawn_generation() != 0
            && guest.spawn_generation() != 0
            && host.start_allowed()
            && guest.start_allowed(),
        &format!(
            "managed countdown grants and clock: phases={}/{} rounds={}/{} spawns={}/{} clocks={}/{}",
            host.match_phase(),
            guest.match_phase(),
            host.round_id(),
            guest.round_id(),
            host.spawn_generation(),
            guest.spawn_generation(),
            host.clock_ready(),
            guest.clock_ready(),
        ),
    );
    let host_grant = host.take_spawn_grant().expect("host spawn grant");
    let guest_grant = guest.take_spawn_grant().expect("guest spawn grant");
    let host_elapsed = host.race_time_seconds();
    let guest_elapsed = guest.race_time_seconds();
    let uncertainty =
        f64::from(host.clock_uncertainty_ms() + guest.clock_uncertainty_ms()) / 1_000.0;
    require(
        host_elapsed >= 0.0
            && guest_elapsed >= 0.0
            && (host_elapsed - guest_elapsed).abs() <= uncertainty,
        "both clients agree on the authoritative race clock within measured uncertainty",
    );
    require(
        (host_grant.pos_x, host_grant.pos_y) != (guest_grant.pos_x, guest_grant.pos_y),
        "initial racers receive distinct staggered start positions",
    );
    require(
        !host.is_deleter_enabled() && !guest.is_deleter_enabled(),
        "race keeps the lobby's Deleter setting",
    );
    let address = fixture.platform_url.trim_start_matches("http://");
    let locked = request(
        address,
        "PUT",
        &format!("/v1/rooms/{}/settings", fixture.room_id),
        &fixture.host_session,
        &serde_json::json!({"name":"Rust smoke","public":true,"mode":"retry",
            "deleter_enabled":true,"playlist":[{"id":"level1-01","revision":"smoke"}]})
        .to_string(),
    )
    .expect("race settings request");
    require(
        locked.starts_with(b"HTTP/1.1 409"),
        "the Deleter setting is locked during the race",
    );
    require(
        host_grant.map_epoch == host.get_session_epoch()
            && host_grant.round_id == host.round_id()
            && guest_grant.map_epoch == guest.get_session_epoch()
            && guest_grant.round_id == guest.round_id(),
        "spawn grants bind active managed round",
    );

    // A new racer can join an open Retry race after its client has verified
    // the selected native map. It receives the current round's spawn without
    // disturbing the two original racers.
    let late_session = authenticate(&fixture, "local-late");
    let late_token = join_token(&fixture, &late_session);
    let mut late_joiner = NetworkManager::new();
    require(
        late_joiner.initialize(&fixture.ip, fixture.port, "Rust Late", &late_token),
        "late joiner initialization",
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    while !(late_joiner.is_connected()
        && late_joiner.has_session()
        && late_joiner.is_managed_match()
        && late_joiner.match_phase() == 5)
        && Instant::now() < deadline
    {
        advance_three(&mut host, &mut guest, &mut late_joiner);
    }
    require(
        late_joiner.match_phase() == 5,
        "late joiner receives the active race snapshot",
    );
    late_joiner.set_approved_map(verified_map());
    late_joiner.set_ready_intent(true);
    require(
        late_joiner.report_native_ready(),
        "late joiner native-ready enqueue",
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    while !(late_joiner.spawn_generation() != 0 && late_joiner.start_allowed())
        && Instant::now() < deadline
    {
        advance_three(&mut host, &mut guest, &mut late_joiner);
    }
    require(
        late_joiner.spawn_generation() != 0 && late_joiner.start_allowed(),
        "late joiner receives a current-race spawn grant",
    );
    let late_grant = late_joiner.take_spawn_grant().expect("late join grant");
    require(
        (late_grant.pos_x, late_grant.pos_y) != (host_grant.pos_x, host_grant.pos_y)
            && (late_grant.pos_x, late_grant.pos_y) != (guest_grant.pos_x, guest_grant.pos_y),
        "late joiner receives a distinct staggered start position",
    );
    send_spawn_pose(&mut late_joiner, late_grant);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut host_saw_late_joiner = false;
    let mut next_report = Instant::now();
    while !host_saw_late_joiner && Instant::now() < deadline {
        if Instant::now() >= next_report {
            send_spawn_pose(&mut late_joiner, late_grant);
            next_report = Instant::now() + Duration::from_millis(35);
        }
        host.update(
            |packet| {
                host_saw_late_joiner |= packet.player_id == late_grant.player_id
                    && packet.spawn_generation == late_grant.spawn_generation
            },
            |_| {},
        );
        guest.update(|_| {}, |_| {});
        late_joiner.update(|_| {}, |_| {});
        thread::sleep(STEP);
    }
    require(
        host_saw_late_joiner,
        "original racer receives the late joiner's transform",
    );
    send_spawn_pose(&mut host, host_grant);
    send_spawn_pose(&mut guest, guest_grant);
    for _ in 0..100 {
        advance_three(&mut host, &mut guest, &mut late_joiner);
    }
    let rejected_pose = SpawnGrantPacket {
        pos_x: 100_000.,
        ..host_grant
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut correction = None;
    let mut next_report = Instant::now();
    while correction.is_none() && Instant::now() < deadline {
        if Instant::now() >= next_report {
            send_spawn_pose(&mut host, rejected_pose);
            next_report = Instant::now() + Duration::from_millis(50);
        }
        advance_three(&mut host, &mut guest, &mut late_joiner);
        correction = host.take_local_correction();
    }
    require(correction.is_some(), "managed authoritative correction");

    require(host.report_death(), "Retry reports a native death");
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut guest_saw_respawn, mut late_saw_respawn) = (false, false);
    let is_retry_spawn = |packet: &runwaymp::protocol::PlayerPacket| {
        packet.player_id == host_grant.player_id
            && packet.spawn_generation == host_grant.spawn_generation + 1
            && packet.sequence == 0
    };
    while !(guest_saw_respawn && late_saw_respawn) && Instant::now() < deadline {
        host.update(|_| {}, |_| {});
        guest.update(|packet| guest_saw_respawn |= is_retry_spawn(packet), |_| {});
        late_joiner.update(|packet| late_saw_respawn |= is_retry_spawn(packet), |_| {});
        thread::sleep(STEP);
    }
    require(
        guest_saw_respawn && late_saw_respawn,
        "both observers receive the new life before the retrying client sends a transform",
    );
    require(
        host.spawn_generation() == host_grant.spawn_generation + 1
            && guest.spawn_generation() == guest_grant.spawn_generation
            && late_joiner.spawn_generation() == late_grant.spawn_generation,
        "only the crashed racer receives new driving authority",
    );
    let crashes = guest.take_remote_crashes();
    require(
        crashes.len() == 1
            && crashes[0].player_id == host_grant.player_id
            && crashes[0].spawn_generation == host_grant.spawn_generation,
        "Retry broadcasts the old life crash before spawning the new life",
    );
    require(
        guest.match_phase() == 5
            && !guest.local_round_complete()
            && guest.take_spawn_grant().is_none(),
        "a remote crash does not interrupt the other racer's life",
    );
    let leave = platform_request(
        &fixture,
        "DELETE",
        &format!("/v1/rooms/{}/leave", fixture.room_id),
        &late_session,
        "{}",
    );
    require(
        leave.starts_with(b"HTTP/1.1 200"),
        "late joiner leaves the room",
    );
    late_joiner.shutdown();
    wait_for(
        &mut host,
        &mut guest,
        "both original racers observe the late joiner leave",
        |host, guest| host.get_player_count() == 2 && guest.get_player_count() == 2,
    );
    guest.request_retry();
    wait_for(
        &mut host,
        &mut guest,
        "manual Retry also receives a new grant",
        |host, guest| {
            host.spawn_generation() > host_grant.spawn_generation
                && guest.spawn_generation() > guest_grant.spawn_generation
                && host.start_allowed()
                && guest.start_allowed()
        },
    );
    let host_retry = host.take_spawn_grant().expect("host retry grant");
    let guest_retry = guest.take_spawn_grant().expect("guest retry grant");
    require(
        host.race_time_seconds() >= host_elapsed && guest.race_time_seconds() >= guest_elapsed,
        "a retry does not restart either client's shared race clock",
    );
    require(
        host_grant.race_elapsed_ms == 0
            && guest_grant.race_elapsed_ms == 0
            && host_retry.race_elapsed_ms > 0
            && guest_retry.race_elapsed_ms > 0,
        "the worker grants a new Deleter chase on Retry",
    );
    wait_for(
        &mut host,
        &mut guest,
        "managed workers publish the map clock",
        |host, guest| host.level_time_seconds() >= 0.0 && guest.level_time_seconds() >= 0.0,
    );
    require(
        (host_retry.pos_x, host_retry.pos_y) == (host_grant.pos_x, host_grant.pos_y)
            && (guest_retry.pos_x, guest_retry.pos_y) == (guest_grant.pos_x, guest_grant.pos_y),
        "retries return racers to their stable assigned starts",
    );
    send_spawn_pose(&mut host, host_retry);
    send_spawn_pose(&mut guest, guest_retry);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut host_saw_guest = false;
    let mut guest_saw_host = false;
    let mut next_report = Instant::now();
    while !(host_saw_guest && guest_saw_host) && Instant::now() < deadline {
        if Instant::now() >= next_report {
            send_spawn_pose(&mut host, host_retry);
            send_spawn_pose(&mut guest, guest_retry);
            next_report = Instant::now() + Duration::from_millis(35);
        }
        host.update(
            |packet| {
                host_saw_guest |= packet.player_id == guest_retry.player_id
                    && packet.spawn_generation == guest_retry.spawn_generation
            },
            |_| {},
        );
        guest.update(
            |packet| {
                guest_saw_host |= packet.player_id == host_retry.player_id
                    && packet.spawn_generation == host_retry.spawn_generation
            },
            |_| {},
        );
        thread::sleep(STEP);
    }
    require(
        host_saw_guest && guest_saw_host,
        "both clients receive fresh transforms after retry",
    );
    #[cfg(feature = "dev-tools")]
    let mut host_finish_pose = host_retry;
    #[cfg(not(feature = "dev-tools"))]
    let host_finish_pose = host_retry;

    #[cfg(feature = "dev-tools")]
    {
        wait_for(
            &mut host,
            &mut guest,
            "clock ready for developer teleport",
            |host, guest| host.start_allowed() && guest.start_allowed(),
        );
        send_spawn_pose(&mut guest, guest_retry);
        require(
            host.request_dev_teleport(guest_retry.player_id),
            &format!(
                "queued developer teleport (connected={}, phase={}, clock={}, drive={}, local={}, target={}, error={})",
                host.is_connected(),
                host.match_phase(),
                host.clock_ready(),
                host.start_allowed(),
                host.get_local_player_id(),
                guest_retry.player_id,
                host.get_last_error()
            ),
        );
        if fixture.dev_tools {
            wait_for(
                &mut host,
                &mut guest,
                "local developer teleport grant",
                |host, _| host.spawn_generation() > host_retry.spawn_generation,
            );
            let teleport = host.take_spawn_grant().expect("teleport grant");
            require(
                teleport.dev_teleport && teleport.pos_y == guest_retry.pos_y + 350.0,
                "teleport placed the car beside the target",
            );
            send_spawn_pose(&mut host, teleport);
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut observed = false;
            let mut next_report = Instant::now();
            while !observed && Instant::now() < deadline {
                if Instant::now() >= next_report {
                    send_spawn_pose(&mut host, teleport);
                    next_report = Instant::now() + Duration::from_millis(35);
                }
                host.update(|_| {}, |_| {});
                guest.update(
                    |packet| {
                        observed |= packet.player_id == teleport.player_id
                            && packet.spawn_generation == teleport.spawn_generation
                            && packet.pos_y == teleport.pos_y
                    },
                    |_| {},
                );
                thread::sleep(STEP);
            }
            require(observed, "guest receives the teleported car's new pose");
            host.request_retry();
            wait_for(
                &mut host,
                &mut guest,
                "return to start after developer teleport",
                |host, _| host.spawn_generation() > teleport.spawn_generation,
            );
            let return_grant = host.take_spawn_grant().expect("return to start grant");
            host_finish_pose = return_grant;
            send_spawn_pose(&mut host, return_grant);
            for _ in 0..20 {
                advance(&mut host, &mut guest);
            }
        } else {
            let deadline = Instant::now() + Duration::from_millis(350);
            while Instant::now() < deadline {
                advance(&mut host, &mut guest);
            }
            require(
                host.spawn_generation() == host_retry.spawn_generation,
                "production worker rejected the developer teleport",
            );
        }
    }

    // Reliable finish can be serviced before the unreliable pose, and older
    // poses can age out while the development teleport is exercised.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut host_pose_confirmed = false;
    let mut guest_pose_confirmed = false;
    let mut next_report = Instant::now();
    while !(host_pose_confirmed && guest_pose_confirmed) && Instant::now() < deadline {
        if Instant::now() >= next_report {
            send_spawn_pose(&mut host, host_finish_pose);
            send_spawn_pose(&mut guest, guest_retry);
            next_report = Instant::now() + Duration::from_millis(35);
        }
        host.update(
            |packet| {
                guest_pose_confirmed |= packet.player_id == guest_retry.player_id
                    && packet.spawn_generation == guest_retry.spawn_generation;
            },
            |_| {},
        );
        guest.update(
            |packet| {
                host_pose_confirmed |= packet.player_id == host_finish_pose.player_id
                    && packet.spawn_generation == host_finish_pose.spawn_generation;
            },
            |_| {},
        );
        thread::sleep(STEP);
    }
    require(
        host_pose_confirmed && guest_pose_confirmed,
        "fresh finish poses reach the worker",
    );
    host.report_finish();
    guest.report_finish();
    wait_for(
        &mut host,
        &mut guest,
        "managed finish enters results",
        |host, guest| host.match_phase() == 6 && guest.match_phase() == 6,
    );

    let prior_id = guest.get_local_player_id();
    guest.shutdown();
    for _ in 0..100 {
        host.update(|_| {}, |_| {});
        thread::sleep(STEP);
    }
    let token = reconnect_token(&fixture);
    require(
        guest.initialize(&fixture.ip, fixture.port, "Rust Guest", &token),
        "managed reconnect initialization",
    );
    wait_for(
        &mut host,
        &mut guest,
        "managed reconnect snapshot",
        |host, guest| {
            guest.is_connected()
                && guest.has_session()
                && guest.is_managed_match()
                && guest.get_session_map() == "level1-01"
                && guest.get_local_player_id() != prior_id
                && host.get_player_count() == 2
        },
    );
    vote_and_start_next_map(&fixture, &mut host, &mut guest);
    host.shutdown();
    guest.shutdown();

    // One Life uses the same admission and transport path, with two extra
    // guarantees. New racers cannot enter a closed active race, and an
    // eliminated account stays a spectator after explicitly leaving then
    // rejoining the same room.
    let (_one_life_process, one_life) = start_fixture(&fixture_path, "one_life", false);
    let mut one_life_host = NetworkManager::new();
    let mut one_life_guest = NetworkManager::new();
    require(
        one_life_host.initialize(
            &one_life.ip,
            one_life.port,
            "One Life Host",
            &one_life.host_token,
        ),
        "one life host initialization",
    );
    require(
        one_life_guest.initialize(
            &one_life.ip,
            one_life.port,
            "One Life Guest",
            &one_life.guest_token,
        ),
        "one life guest initialization",
    );
    wait_for(
        &mut one_life_host,
        &mut one_life_guest,
        "one life managed admissions/session",
        |host, guest| {
            host.is_connected() && guest.is_connected() && host.has_session() && guest.has_session()
        },
    );
    one_life_host.set_approved_map(verified_map());
    one_life_guest.set_approved_map(verified_map());
    one_life_host.set_ready_intent(true);
    one_life_guest.set_ready_intent(true);
    start_match(&one_life);
    wait_for(
        &mut one_life_host,
        &mut one_life_guest,
        "one life map loading",
        |host, guest| host.match_phase() == 2 && guest.match_phase() == 2,
    );
    require(
        one_life_host.report_native_ready() && one_life_guest.report_native_ready(),
        "one life native-ready enqueue",
    );
    wait_for(
        &mut one_life_host,
        &mut one_life_guest,
        "one life race grants",
        |host, guest| {
            host.match_phase() == 5
                && guest.match_phase() == 5
                && host.start_allowed()
                && guest.start_allowed()
        },
    );
    let one_life_host_grant = one_life_host
        .take_spawn_grant()
        .expect("one life host grant");
    let one_life_guest_grant = one_life_guest
        .take_spawn_grant()
        .expect("one life guest grant");
    send_spawn_pose(&mut one_life_host, one_life_host_grant);
    send_spawn_pose(&mut one_life_guest, one_life_guest_grant);
    let blocked_session = authenticate(&one_life, "local-one-life-late");
    let blocked_join = platform_request(
        &one_life,
        "POST",
        &format!("/v1/rooms/{}/join", one_life.room_id),
        &blocked_session,
        "{}",
    );
    require(
        blocked_join.starts_with(b"HTTP/1.1 409"),
        "closed One Life race rejects a new late join",
    );

    one_life_guest.report_death();
    wait_for(
        &mut one_life_host,
        &mut one_life_guest,
        "one life death enters spectator state",
        |_, guest| guest.is_eliminated() && !guest.start_allowed(),
    );
    let crashes = one_life_host.take_remote_crashes();
    require(
        crashes.len() == 1,
        "one accepted death sends exactly one remote crash event",
    );
    let crash = crashes[0];
    require(
        crash.player_id == one_life_guest_grant.player_id
            && crash.map_epoch == one_life_guest_grant.map_epoch
            && crash.round_id == one_life_guest_grant.round_id
            && crash.spawn_generation == one_life_guest_grant.spawn_generation
            && crash.origin_x == one_life_guest_grant.origin_x
            && crash.origin_y == one_life_guest_grant.origin_y
            && crash.origin_z == one_life_guest_grant.origin_z
            && crash.pos_x == one_life_guest_grant.pos_x
            && crash.pos_y == one_life_guest_grant.pos_y
            && crash.pos_z == one_life_guest_grant.pos_z
            && crash.pitch == one_life_guest_grant.pitch
            && crash.yaw == one_life_guest_grant.yaw
            && crash.roll == one_life_guest_grant.roll,
        "remote crash uses the authoritative last accepted pose",
    );
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        advance(&mut one_life_host, &mut one_life_guest);
    }
    require(
        one_life_host.take_remote_crashes().is_empty(),
        "reliable delivery does not duplicate a remote crash visual event",
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut spectator_saw_host = false;
    let mut next_report = Instant::now();
    let camera = CameraPose {
        location: Vec3 {
            x: one_life_host_grant.pos_x - 800.0,
            y: one_life_host_grant.pos_y,
            z: one_life_host_grant.pos_z + 150.0,
        },
        rotation: Rot {
            pitch: -9.0,
            yaw: 23.0,
            roll: 4.0,
        },
        fov: 103.0,
    };
    while !spectator_saw_host && Instant::now() < deadline {
        if Instant::now() >= next_report {
            let grant = one_life_host_grant;
            one_life_host.send_transform_with_camera(
                grant.map_epoch,
                grant.origin_x,
                grant.origin_y,
                grant.origin_z,
                grant.pos_x,
                grant.pos_y,
                grant.pos_z,
                grant.pitch,
                grant.yaw,
                grant.roll,
                -1.0,
                VehicleAnimation::default(),
                Some(camera),
            );
            next_report = Instant::now() + Duration::from_millis(35);
        }
        one_life_host.update(|_| {}, |_| {});
        one_life_guest.update(
            |packet| {
                spectator_saw_host |= packet.player_id == one_life_host_grant.player_id
                    && packet.spawn_generation == one_life_host_grant.spawn_generation
                    && packet.camera == Some(camera)
            },
            |_| {},
        );
        thread::sleep(STEP);
    }
    require(
        spectator_saw_host,
        "eliminated One Life spectator receives the live racer camera with the transform",
    );

    let leave = platform_request(
        &one_life,
        "DELETE",
        &format!("/v1/rooms/{}/leave", one_life.room_id),
        &one_life.guest_session,
        "{}",
    );
    require(
        leave.starts_with(b"HTTP/1.1 200"),
        "one life explicit leave",
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while one_life_guest.is_connected() && Instant::now() < deadline {
        advance(&mut one_life_host, &mut one_life_guest);
    }
    one_life_guest.shutdown();
    let eliminated_token = join_token(&one_life, &one_life.guest_session);
    require(
        one_life_guest.initialize(
            &one_life.ip,
            one_life.port,
            "One Life Guest",
            &eliminated_token,
        ),
        "eliminated one life rejoin initialization",
    );
    wait_for(
        &mut one_life_host,
        &mut one_life_guest,
        "eliminated one life rejoin lifecycle snapshot",
        |host, guest| {
            host.is_connected()
                && guest.is_connected()
                && guest.match_phase() == 5
                && guest.is_eliminated()
        },
    );
    one_life_guest.set_approved_map(verified_map());
    one_life_guest.set_ready_intent(true);
    let _ = one_life_guest.report_native_ready();
    one_life_guest.request_retry();
    let deadline = Instant::now() + Duration::from_millis(750);
    while Instant::now() < deadline {
        advance(&mut one_life_host, &mut one_life_guest);
    }
    require(
        one_life_guest.is_eliminated()
            && one_life_guest.spawn_generation() == 0
            && !one_life_guest.start_allowed()
            && one_life_guest.take_spawn_grant().is_none(),
        "eliminated One Life rejoin remains spectator without a spawn grant",
    );
    one_life_host.shutdown();
    one_life_guest.shutdown();
    println!(
        "PASS: managed Rust ENet admission, late join, One Life spectator, grants, clock, correction, finish, vote rotation, and reconnect smoke."
    );
}
