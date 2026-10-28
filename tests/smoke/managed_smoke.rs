//! Managed-match interoperability smoke for the production Rust ENet client.
//! Build `server`'s test binary, then pass that executable as this program's
//! only argument. The fixture uses the real Go signer, worker bootstrap, and
//! worker-to-master admission confirmation; simulated native readiness is the
//! only game-dependent step.
use runwaymp::network::{ApprovedMapMetadata, NetworkManager};
use runwaymp::protocol::VehicleAnimation;
use serde::Deserialize;
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, ChildStdin, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const STEP: Duration = Duration::from_millis(2);

#[derive(Deserialize)]
struct Fixture {
    ip: String,
    port: u16,
    host_token: String,
    guest_token: String,
    platform_url: String,
    host_session: String,
    guest_session: String,
    room_id: String,
}

struct FixtureProcess {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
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

fn fixture(path: &str) -> (FixtureProcess, Fixture) {
    let mut child = Command::new(path)
        .env("RUNWAYMP_MANAGED_SMOKE_FIXTURE", "1")
        .arg("--test.run=^TestManagedSmokeFixture$")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start managed fixture");
    let stdout = child.stdout.take().expect("fixture stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut ready = None;
    for _ in 0..16 {
        line.clear();
        reader
            .read_line(&mut line)
            .expect("read managed fixture handoff");
        if line.trim_start().starts_with('{') {
            ready = serde_json::from_str(&line).ok();
            break;
        }
    }
    let ready = ready.expect("decode managed fixture handoff");
    (
        FixtureProcess {
            stdin: child.stdin.take(),
            child,
        },
        ready,
    )
}

fn platform_post(fixture: &Fixture, session: &str, path: &str) -> Vec<u8> {
    let parsed = url::Url::parse(&fixture.platform_url).expect("fixture platform URL");
    let host = parsed.host_str().expect("fixture platform host");
    let port = parsed
        .port_or_known_default()
        .expect("fixture platform port");
    let mut stream = TcpStream::connect((host, port)).expect("connect fixture platform");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set fixture read timeout");
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        session
    );
    stream
        .write_all(request.as_bytes())
        .expect("request managed reconnect");
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .expect("read managed reconnect");
    response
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
        thread::sleep(Duration::from_millis(20));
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
        .expect("usage: managed_smoke <server-test-fixture.exe>");
    let (_fixture_process, fixture) = fixture(&fixture_path);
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

    // This deliberately simulates only the native load/anchor/finish-hook
    // verdicts. Actual UObject travel remains a native-game acceptance test.
    host.set_approved_map(verified_map());
    guest.set_approved_map(verified_map());
    host.set_ready_intent(true);
    guest.set_ready_intent(true);
    require(host.report_native_ready(), "host native-ready enqueue");
    require(guest.report_native_ready(), "guest native-ready enqueue");
    // Let both reliable Ready packets reach the worker before its owner asks
    // the master to begin staging.
    for _ in 0..300 {
        advance(&mut host, &mut guest);
    }
    start_match(&fixture);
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
    require(
        host_grant.map_epoch == host.get_session_epoch()
            && host_grant.round_id == host.round_id()
            && guest_grant.map_epoch == guest.get_session_epoch()
            && guest_grant.round_id == guest.round_id(),
        "spawn grants bind active managed round",
    );

    host.send_local_transform(
        host.get_session_epoch(),
        host_grant.origin_x,
        host_grant.origin_y,
        host_grant.origin_z,
        host_grant.pos_x,
        host_grant.pos_y,
        host_grant.pos_z,
        host_grant.pitch,
        host_grant.yaw,
        host_grant.roll,
        -1.,
        VehicleAnimation::default(),
    );
    guest.send_local_transform(
        guest.get_session_epoch(),
        guest_grant.origin_x,
        guest_grant.origin_y,
        guest_grant.origin_z,
        guest_grant.pos_x,
        guest_grant.pos_y,
        guest_grant.pos_z,
        guest_grant.pitch,
        guest_grant.yaw,
        guest_grant.roll,
        -1.,
        VehicleAnimation::default(),
    );
    for _ in 0..100 {
        advance(&mut host, &mut guest);
    }
    host.send_local_transform(
        host.get_session_epoch(),
        host_grant.origin_x,
        host_grant.origin_y,
        host_grant.origin_z,
        100_000.,
        host_grant.pos_y,
        host_grant.pos_z,
        host_grant.pitch,
        host_grant.yaw,
        host_grant.roll,
        -1.,
        VehicleAnimation::default(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut correction = None;
    while correction.is_none() && Instant::now() < deadline {
        advance(&mut host, &mut guest);
        correction = host.take_local_correction();
    }
    require(correction.is_some(), "managed authoritative correction");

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
    host.shutdown();
    guest.shutdown();
    println!(
        "PASS: managed Rust ENet admission, ready, grants, clock, correction, finish, and reconnect smoke."
    );
}
