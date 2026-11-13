use runwaymp_protocol as wire;
use runwaymp_server::transport::{CHANNEL_GAMEPLAY, Transport, TransportConfig, TransportEvent};
use rusty_enet::{EventNoRef, Host, HostSettings, Packet};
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
        .expect("nonblocking client socket");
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

fn connect(server: &mut Transport, client: &mut Host<UdpSocket>) -> rusty_enet::PeerID {
    client
        .connect(
            server.local_addr().expect("server address"),
            2,
            wire::VERSION as u32,
        )
        .expect("connect request");
    client.flush();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut connected = None;
    while Instant::now() < deadline {
        while let Some(event) = client.service().expect("client service") {
            if let EventNoRef::Connect { peer, .. } = event.no_ref() {
                connected = Some(peer);
            }
        }
        let _ = server.poll();
        if let Some(peer) = connected.filter(|_| server.player_count() == 1) {
            return peer;
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("ENet loopback handshake timed out")
}

#[test]
fn admits_versioned_loopback_peer_and_emits_transform() {
    let mut server = Transport::bind(TransportConfig::local(0)).expect("bind server");
    let mut client = client();
    let peer = connect(&mut server, &mut client);

    let player_id = server
        .players()
        .next()
        .map(|(id, _)| id)
        .expect("server should admit a compatible peer");
    assert_eq!(server.player_count(), 1);

    let transform = wire::ClientTransformPacket {
        sequence: 1,
        ..wire::ClientTransformPacket::default()
    };
    client
        .get_peer_mut(peer)
        .expect("connected peer")
        .send(CHANNEL_GAMEPLAY, &Packet::unreliable(transform.encode()))
        .expect("send transform");
    client.flush();

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if server.poll().into_iter().any(|event| matches!(event, TransportEvent::Transform { player_id: id, packet } if id == player_id && packet.sequence == 1)) {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("server did not receive a valid transform")
}

#[test]
fn session_rejects_invalid_rule_bits() {
    let mut server = Transport::bind(TransportConfig::local(0)).expect("bind server");
    assert!(!server.set_session("Campaign/01", wire::VALID_RULES_MASK | 0x80));
    assert!(server.set_session("Campaign/01", wire::DEFAULT_RULES));
    assert_eq!(server.session().map_epoch, 1);
}

#[test]
fn managed_session_accepts_new_epoch_for_the_same_map() {
    let mut config = TransportConfig::local(0);
    config.admission = Some(Arc::new(|token| {
        (!token.is_empty()).then(|| token.to_owned())
    }));
    let mut server = Transport::bind(config).expect("bind managed server");
    assert!(server.set_managed_session("Campaign/01", wire::DEFAULT_RULES, 3));
    assert!(server.set_managed_session("Campaign/01", wire::DEFAULT_RULES, 4));
    assert_eq!(server.session().map_epoch, 4);
}

#[test]
fn explicit_disconnect_prunes_peer_and_reports_once() {
    let mut server = Transport::bind(TransportConfig::local(0)).expect("bind server");
    let mut client = client();
    let _peer = connect(&mut server, &mut client);
    let player_id = server
        .players()
        .next()
        .map(|(id, _)| id)
        .expect("admitted player");

    server.disconnect_player(player_id);
    assert_eq!(
        server.player_count(),
        0,
        "peer mapping must be pruned synchronously"
    );
    assert!(server.poll().into_iter().any(
        |event| matches!(event, TransportEvent::Disconnected { player_id: id } if id == player_id)
    ));
    assert!(!server.poll().into_iter().any(|event| matches!(event, TransportEvent::Disconnected { player_id: id } if id == player_id)), "disconnect event must not be duplicated");
}
