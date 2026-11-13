//! Two production Rust ENet clients against the Rust relay.
//! Start the relay separately (for example `target/debug/runwaymp-server.exe`) and pass its
//! UDP port as the first argument. This intentionally has no test-only socket
//! implementation: it exercises `NetworkManager` and rusty_enet end to end.
use runwaymp::network::NetworkManager;
use runwaymp::protocol::{CameraPose, Rot, Vec3, VehicleAnimation};
use std::{
    env, thread,
    time::{Duration, Instant},
};

fn require(value: bool, message: &str) {
    assert!(value, "{message}");
}
fn main() {
    let port = env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(17777);
    let mut host = NetworkManager::new();
    let mut guest = NetworkManager::new();
    require(
        host.initialize("127.0.0.1", port, "Rust Host", ""),
        "host initialization",
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !host.has_session() && Instant::now() < deadline {
        host.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    if !(host.is_connected() && host.is_host()) {
        panic!(
            "host welcome/session: {:?} {}",
            host.state(),
            host.get_last_error()
        );
    }
    host.set_appearance("host-car");
    require(
        guest.initialize("localhost", port, "Rust Guest", ""),
        "guest initialization",
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received = Vec::new();
    while !(host.has_session() && guest.has_session()) && Instant::now() < deadline {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(
        host.is_connected() && guest.is_connected(),
        "two-client handshake",
    );
    require(
        host.get_local_player_id() != guest.get_local_player_id(),
        "fresh player IDs",
    );
    require(
        host.get_player_count() == 2 && guest.get_player_count() == 2,
        "roster count",
    );
    require(
        guest.get_player_name(host.get_local_player_id()) == "Rust Host",
        "late join name",
    );
    require(
        guest.get_player_appearance(host.get_local_player_id()) == "host-car",
        "late join appearance",
    );
    guest.set_player_name("Rust Guest Renamed");
    guest.set_appearance("guest-car");
    let deadline = Instant::now() + Duration::from_secs(2);
    while host.get_player_name(guest.get_local_player_id()) != "Rust Guest Renamed"
        && Instant::now() < deadline
    {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(
        host.get_player_appearance(guest.get_local_player_id()) == "guest-car",
        "appearance update",
    );
    host.set_rules(7);
    host.select_map("level1-01");
    let deadline = Instant::now() + Duration::from_secs(2);
    while guest.get_session_map() != "level1-01" && Instant::now() < deadline {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(
        guest.get_session_map() == "level1-01" && guest.is_car_bumps_enabled(),
        "rules/map propagation",
    );
    let epoch = guest.get_session_epoch();
    let animation = VehicleAnimation {
        wheel_z: [12., 0., 0., 0., 44.],
        wheel_spin: [1.; 4],
        flags: 3,
        ..Default::default()
    };
    let camera = CameraPose {
        location: Vec3 {
            x: -788.0,
            y: 34.0,
            z: 240.0,
        },
        rotation: Rot {
            pitch: -8.0,
            yaw: 20.0,
            roll: 0.0,
        },
        fov: 105.0,
    };
    // The relay only publishes a transform to peers that have reported a pose
    // for this map epoch. Seed the host first, exactly as two live clients do.
    host.send_local_transform(
        host.get_session_epoch(),
        0,
        0,
        0,
        0.,
        0.,
        0.,
        0.,
        0.,
        0.,
        -1.,
        VehicleAnimation::default(),
    );
    for _ in 0..10 {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    // Give the relay time to receive the host seed before submitting the
    // guest's first transform.
    for _ in 0..50 {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    received.clear();
    let deadline = Instant::now() + Duration::from_secs(2);
    while received.is_empty() && Instant::now() < deadline {
        guest.send_transform_with_camera(
            epoch,
            100,
            200,
            300,
            12.,
            34.,
            56.,
            10.,
            20.,
            30.,
            0.375,
            animation,
            Some(camera),
        );
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(
        received.last().is_some_and(|p| {
            p.player_id == guest.get_local_player_id()
                && p.origin_x == 100
                && p.progress == 0.375
                && p.animation.wheel_z[4] == 44.
                && p.camera == Some(camera)
        }),
        "transform relay, animation, and player camera",
    );
    // ENet unreliable traffic can still be in flight after the first accepted
    // guest pose. Drain it before proving a rejected pose is not relayed.
    for _ in 0..50 {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    received.clear();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut correction = None;
    while correction.is_none() && Instant::now() < deadline {
        guest.send_local_transform(
            epoch, 100, 200, 300, 100_000., 34., 56., 10., 20., 30., 0.375, animation,
        );
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        correction = guest.take_local_correction();
        thread::sleep(Duration::from_millis(2));
    }
    require(received.is_empty(), "rejected transform relayed");
    require(
        correction.is_some_and(|p| {
            p.player_id == guest.get_local_player_id()
                && p.origin_x == 100
                && p.pos_x == 12.
                && p.yaw == 20.
        }),
        "reliable correction",
    );
    // Let the final valid unreliable datagrams settle before verifying that a
    // rejected stale-epoch submission cannot add another remote pose.
    for _ in 0..50 {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    received.clear();
    guest.send_local_transform(
        epoch + 1,
        0,
        0,
        0,
        1.,
        2.,
        3.,
        0.,
        0.,
        0.,
        -1.,
        VehicleAnimation::default(),
    );
    for _ in 0..50 {
        host.update(|p| received.push(*p), |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(received.is_empty(), "stale epoch leaked");
    let old = guest.get_local_player_id();
    guest.shutdown();
    for _ in 0..100 {
        host.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(host.get_player_count() == 1, "disconnect roster");
    require(
        guest.initialize("127.0.0.1", port, "Rust Guest", ""),
        "reconnect initialization",
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !guest.is_connected() && Instant::now() < deadline {
        host.update(|_| {}, |_| {});
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(
        guest.is_connected() && guest.get_local_player_id() != old && host.get_player_count() == 2,
        "reconnect identity",
    );
    require(guest.is_car_bumps_enabled(), "reconnect rules snapshot");
    host.shutdown();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !guest.is_host() && Instant::now() < deadline {
        guest.update(|_| {}, |_| {});
        thread::sleep(Duration::from_millis(2));
    }
    require(
        guest.is_host() && guest.get_player_count() == 1,
        "host transfer",
    );
    guest.shutdown();
    println!(
        "PASS: Rust ENet roster, names, cosmetics, rules, map epoch, relay, correction, reconnect and host transfer smoke."
    );
}
