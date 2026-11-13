use runwaymp_protocol as wire;
use runwaymp_server::{
    match_runtime::{MatchConfig, MatchPhase, Transform},
    transport::{CHANNEL_CONTROL, CHANNEL_GAMEPLAY, TransportConfig},
    worker::{ManagedWorker, WorkerConfig},
};
use rusty_enet::{EventNoRef, Host, HostSettings, Packet, PeerID};
use std::{
    net::UdpSocket,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

fn client() -> Host<UdpSocket> {
    let socket = UdpSocket::bind("127.0.0.1:0").expect("bind client socket");
    socket
        .set_nonblocking(true)
        .expect("make client socket nonblocking");
    Host::new(
        socket,
        HostSettings {
            peer_limit: 1,
            channel_limit: 2,
            ..HostSettings::default()
        },
    )
    .expect("create client ENet host")
}

fn worker() -> ManagedWorker {
    let mut transport = TransportConfig::local(0);
    transport.admission = Some(Arc::new(|token| {
        (token == "finish-ordering").then(|| "player-one".to_owned())
    }));
    ManagedWorker::bind(WorkerConfig {
        transport,
        match_config: MatchConfig {
            room_id: "finish-room".into(),
            worker_id: "finish-worker".into(),
            mode: "retry".into(),
            deleter_enabled: false,
            allow_join_in_progress: false,
            map_id: "level2-05s".into(),
            map_epoch: 1,
            start: Transform::default(),
            finish_min: [100.0; 3],
            finish_max: [200.0; 3],
            has_finish_bounds: true,
            manual_start: false,
            min_players: 1,
            max_players: 1,
            race_limit_ms: 10_000,
            finish_grace_ms: 1_000,
            results_duration_ms: 1_000,
        },
        #[cfg(feature = "dev-tools")]
        dev_tools: true,
    })
    .expect("bind managed worker")
}

fn connect(worker: &mut ManagedWorker, client: &mut Host<UdpSocket>) -> PeerID {
    client
        .connect(
            worker.local_addr().expect("worker address"),
            2,
            wire::VERSION as u32,
        )
        .expect("connect request");
    client.flush();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut peer = None;
    while Instant::now() < deadline {
        while let Some(event) = client.service().expect("client service") {
            if let EventNoRef::Connect {
                peer: connected, ..
            } = event.no_ref()
            {
                peer = Some(connected);
                client
                    .get_peer_mut(connected)
                    .expect("connected peer")
                    .send(
                        CHANNEL_CONTROL,
                        &Packet::reliable(
                            wire::authenticate("finish-ordering").expect("admission packet"),
                        ),
                    )
                    .expect("send admission");
                client.flush();
            }
        }
        let _ = worker.step();
        if let Some(peer) = peer.filter(|_| worker.runtime().player(1).is_some()) {
            return peer;
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!(
        "managed worker admission timed out (client_connected={}, transport_players={}, phase={:?})",
        peer.is_some(),
        worker.transport().player_count(),
        worker.runtime().state().phase,
    )
}

fn send(client: &mut Host<UdpSocket>, peer: PeerID, channel: u8, packet: Packet) {
    client
        .get_peer_mut(peer)
        .expect("connected peer")
        .send(channel, &packet)
        .expect("send packet");
    client.flush();
}

fn pump(worker: &mut ManagedWorker, client: &mut Host<UdpSocket>, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        while client.service().expect("client service").is_some() {}
        let _ = worker.step();
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn reliable_finish_waits_for_the_following_gameplay_pose() {
    let mut worker = worker();
    let mut client = client();
    let peer = connect(&mut worker, &mut client);
    send(
        &mut client,
        peer,
        CHANNEL_CONTROL,
        Packet::reliable(wire::match_action(wire::PacketType::Ready, 0, 0).unwrap()),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.runtime().state().phase != MatchPhase::Racing && Instant::now() < deadline {
        pump(&mut worker, &mut client, Duration::from_millis(10));
    }
    assert_eq!(worker.runtime().state().phase, MatchPhase::Racing);
    let round_id = worker.runtime().state().round_id;
    let generation = worker
        .runtime()
        .player(1)
        .expect("admitted player")
        .spawn_generation;

    let outside = wire::ClientTransformPacket {
        sequence: 1,
        map_epoch: 1,
        round_id,
        spawn_generation: generation,
        ..wire::ClientTransformPacket::default()
    };
    send(
        &mut client,
        peer,
        CHANNEL_GAMEPLAY,
        Packet::unreliable(outside.encode()),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));

    send(
        &mut client,
        peer,
        CHANNEL_CONTROL,
        Packet::reliable(
            wire::match_action(wire::PacketType::Finish, round_id, generation).unwrap(),
        ),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    assert!(!worker.runtime().player(1).unwrap().finished);

    send(
        &mut client,
        peer,
        CHANNEL_CONTROL,
        Packet::reliable(
            wire::match_action(wire::PacketType::Retry, round_id, generation).unwrap(),
        ),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    let generation = worker.runtime().player(1).unwrap().spawn_generation;
    assert_eq!(generation, 2, "retry should advance the spawn generation");

    let inside = wire::ClientTransformPacket {
        sequence: 1,
        pos_x: 150.0,
        pos_y: 150.0,
        pos_z: 150.0,
        spawn_generation: generation,
        ..outside
    };
    send(
        &mut client,
        peer,
        CHANNEL_GAMEPLAY,
        Packet::unreliable(inside.encode()),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    assert!(
        !worker.runtime().player(1).unwrap().finished,
        "a Finish from the previous spawn generation survived retry"
    );

    let outside = wire::ClientTransformPacket {
        sequence: 2,
        pos_x: 0.0,
        pos_y: 0.0,
        pos_z: 0.0,
        ..inside
    };
    send(
        &mut client,
        peer,
        CHANNEL_GAMEPLAY,
        Packet::unreliable(outside.encode()),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    send(
        &mut client,
        peer,
        CHANNEL_CONTROL,
        Packet::reliable(
            wire::match_action(wire::PacketType::Finish, round_id, generation).unwrap(),
        ),
    );
    pump(&mut worker, &mut client, Duration::from_millis(300));
    let inside = wire::ClientTransformPacket {
        sequence: 3,
        ..inside
    };
    send(
        &mut client,
        peer,
        CHANNEL_GAMEPLAY,
        Packet::unreliable(inside.encode()),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    assert!(
        !worker.runtime().player(1).unwrap().finished,
        "an expired Finish survived beyond the bounded ordering window"
    );

    let outside = wire::ClientTransformPacket {
        sequence: 4,
        ..outside
    };
    send(
        &mut client,
        peer,
        CHANNEL_GAMEPLAY,
        Packet::unreliable(outside.encode()),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    send(
        &mut client,
        peer,
        CHANNEL_CONTROL,
        Packet::reliable(
            wire::match_action(wire::PacketType::Finish, round_id, generation).unwrap(),
        ),
    );
    pump(&mut worker, &mut client, Duration::from_millis(30));
    let inside = wire::ClientTransformPacket {
        sequence: 5,
        ..inside
    };
    send(
        &mut client,
        peer,
        CHANNEL_GAMEPLAY,
        Packet::unreliable(inside.encode()),
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    while !worker.runtime().player(1).unwrap().finished && Instant::now() < deadline {
        pump(&mut worker, &mut client, Duration::from_millis(10));
    }
    assert!(
        worker.runtime().player(1).unwrap().finished,
        "the worker discarded a reliable native Finish that arrived before its matching pose"
    );
}
