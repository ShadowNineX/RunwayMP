//! ENet transport owned by the Rust operator.  It deliberately has no Unreal
//! knowledge: it validates the fixed RunwayMP wire protocol, owns ENet peers,
//! and exposes admitted input to the platform and match layers.

use runwaymp_protocol as wire;
use rusty_enet::{EventNoRef, Host, HostSettings, Packet, PacketKind, PeerID};
use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};

pub const CHANNEL_GAMEPLAY: u8 = 0;
pub const CHANNEL_CONTROL: u8 = 1;
pub const MAX_PLAYERS: usize = 8;
/// Legacy relay instances are not rooms and preserve the old server's larger
/// capacity. Managed workers remain deliberately capped at eight players.
pub const MAX_RELAY_PLAYERS: usize = 4_095;
pub const MAX_PACKET_BYTES: usize = 1_040;
const PENDING_ADMISSION_TIMEOUT: Duration = Duration::from_secs(10);

/// The master supplies this closure for managed rooms. Returning `None`
/// rejects the transport peer before it obtains a player identity.
pub type AdmissionValidator = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct TransportConfig {
    pub listen: SocketAddr,
    pub max_players: usize,
    pub admission: Option<AdmissionValidator>,
}

impl TransportConfig {
    pub fn local(port: u16) -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], port)),
            max_players: MAX_PLAYERS,
            admission: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub host_id: u32,
    pub player_count: u32,
    pub map_epoch: u32,
    pub map_id: String,
    pub rules: u8,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            host_id: 0,
            player_count: 0,
            map_epoch: 0,
            map_id: String::new(),
            rules: wire::DEFAULT_RULES,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransportEvent {
    Connected {
        player_id: u32,
        identity: String,
    },
    Disconnected {
        player_id: u32,
    },
    Transform {
        player_id: u32,
        packet: wire::ClientTransformPacket,
    },
    Ready {
        player_id: u32,
        round_id: u32,
        generation: u32,
    },
    Retry {
        player_id: u32,
        round_id: u32,
        generation: u32,
    },
    DevTeleport {
        player_id: u32,
        request: wire::DevTeleportRequest,
    },
    Finish {
        player_id: u32,
        round_id: u32,
        generation: u32,
    },
    Death {
        player_id: u32,
        round_id: u32,
        generation: u32,
    },
    NativeNotReady {
        player_id: u32,
        round_id: u32,
        generation: u32,
    },
    SetName {
        player_id: u32,
        name: String,
    },
    SetAppearance {
        player_id: u32,
        appearance: String,
    },
    MapSelect {
        player_id: u32,
        map_id: String,
    },
    SetRules {
        player_id: u32,
        rules: u8,
    },
    TimePing {
        player_id: u32,
        client_ms: u64,
    },
}

#[derive(Clone, Debug)]
struct Player {
    id: u32,
    peer: PeerID,
    identity: String,
    name: String,
    appearance: String,
}

/// A single-threaded ENet host. `poll` is intentionally the only mutating
/// entry point for inbound work so platform and match state never race the
/// socket callback path.
pub struct Transport {
    host: Host<UdpSocket>,
    managed: bool,
    admission: Option<AdmissionValidator>,
    pending: HashMap<PeerID, Instant>,
    players: HashMap<u32, Player>,
    peer_players: HashMap<PeerID, u32>,
    forced_events: Vec<TransportEvent>,
    next_player_id: u32,
    session: Session,
    started: Instant,
}

impl Transport {
    pub fn bind(config: TransportConfig) -> std::io::Result<Self> {
        let managed = config.admission.is_some();
        let maximum = if managed {
            MAX_PLAYERS
        } else {
            MAX_RELAY_PLAYERS
        };
        let max_players = config.max_players.clamp(1, maximum);
        let socket = UdpSocket::bind(config.listen)?;
        socket.set_nonblocking(true)?;
        let host = Host::new(
            socket,
            HostSettings {
                peer_limit: max_players,
                channel_limit: 2,
                ..HostSettings::default()
            },
        )
        .map_err(|error| std::io::Error::other(error.to_string()))?;
        Ok(Self {
            host,
            managed,
            admission: config.admission,
            pending: HashMap::new(),
            players: HashMap::new(),
            peer_players: HashMap::new(),
            forced_events: Vec::new(),
            next_player_id: 1,
            session: Session::default(),
            started: Instant::now(),
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.host.socket().local_addr()
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    pub fn players(&self) -> impl Iterator<Item = (u32, &str)> {
        self.players
            .values()
            .map(|player| (player.id, player.identity.as_str()))
    }

    pub fn player_id_for_identity(&self, identity: &str) -> Option<u32> {
        self.players
            .values()
            .find(|player| player.identity == identity)
            .map(|player| player.id)
    }

    pub fn set_session(&mut self, map_id: impl Into<String>, rules: u8) -> bool {
        let map_id = map_id.into();
        if !wire::validation::valid_map_id(&map_id) || rules & !wire::VALID_RULES_MASK != 0 {
            return false;
        }
        if self.session.map_id == map_id && self.session.rules == rules {
            return true;
        }
        self.session.map_id = map_id;
        self.session.rules = rules;
        self.session.map_epoch = self.session.map_epoch.wrapping_add(1).max(1);
        self.broadcast_session();
        true
    }

    /// Applies the authoritative managed-map epoch verbatim. A managed worker
    /// can rotate a revision or repeat a winning map without changing its map
    /// string, and clients must still observe the newer epoch before accepting
    /// MatchState or spawn grants.
    pub fn set_managed_session(
        &mut self,
        map_id: impl Into<String>,
        rules: u8,
        map_epoch: u32,
    ) -> bool {
        let map_id = map_id.into();
        if map_epoch == 0
            || !wire::validation::valid_map_id(&map_id)
            || rules & !wire::VALID_RULES_MASK != 0
        {
            return false;
        }
        if self.session.map_id == map_id
            && self.session.rules == rules
            && self.session.map_epoch == map_epoch
        {
            return true;
        }
        self.session.map_id = map_id;
        self.session.rules = rules;
        self.session.map_epoch = map_epoch;
        self.broadcast_session();
        true
    }

    /// Drains at most 256 ENet events. Bad input always disconnects the
    /// offending peer; decoded-but-unauthorised actions are surfaced for the
    /// platform to decide, never applied in transport.
    pub fn poll(&mut self) -> Vec<TransportEvent> {
        let mut raw = Vec::new();
        for _ in 0..256 {
            match self.host.service() {
                Ok(Some(event)) => raw.push(event.no_ref()),
                Ok(None) => break,
                Err(_) => break,
            }
        }
        let now = Instant::now();
        self.expire_pending(now);
        let mut output = std::mem::take(&mut self.forced_events);
        for event in raw {
            match event {
                EventNoRef::Connect { peer, data } => {
                    if data != wire::VERSION as u32 {
                        if let Some(event) = self.reject(peer) {
                            output.push(event);
                        }
                    } else if self.admission.is_some() {
                        self.pending.insert(peer, now);
                    } else if let Some(event) = self.accept(peer, String::new()) {
                        output.push(event);
                    }
                }
                EventNoRef::Disconnect { peer, .. } => {
                    self.pending.remove(&peer);
                    if let Some(event) = self.disconnect(peer) {
                        output.push(event);
                    }
                }
                EventNoRef::Receive {
                    peer,
                    channel_id,
                    packet,
                } => {
                    if packet.data().len() > MAX_PACKET_BYTES {
                        if let Some(event) = self.reject(peer) {
                            output.push(event);
                        }
                        continue;
                    }
                    if self.pending.contains_key(&peer) {
                        self.admit_pending(peer, channel_id, packet.data(), &mut output);
                    } else {
                        self.handle_packet(peer, channel_id, packet.data(), &mut output);
                    }
                }
            }
        }
        self.host.flush();
        output
    }

    pub fn send_reliable(&mut self, player_id: u32, packet: Vec<u8>) -> bool {
        self.send(player_id, CHANNEL_CONTROL, packet, PacketKind::Reliable)
    }

    /// Corrections are reliable, but stay on the gameplay channel so they
    /// cannot be delayed behind lobby/control traffic.
    pub fn send_gameplay_reliable(&mut self, player_id: u32, packet: Vec<u8>) -> bool {
        self.send(player_id, CHANNEL_GAMEPLAY, packet, PacketKind::Reliable)
    }

    pub fn send_reliable_gameplay(&mut self, player_id: u32, packet: Vec<u8>) -> bool {
        self.send_gameplay_reliable(player_id, packet)
    }

    pub fn send_unreliable(&mut self, player_id: u32, packet: Vec<u8>) -> bool {
        self.send(
            player_id,
            CHANNEL_GAMEPLAY,
            packet,
            PacketKind::Unreliable { sequenced: true },
        )
    }

    pub fn broadcast_reliable(&mut self, packet: Vec<u8>) {
        let ids = self.players.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let _ = self.send_reliable(id, packet.clone());
        }
    }

    pub fn broadcast_unreliable_except(&mut self, except: u32, packet: Vec<u8>) {
        let ids = self
            .players
            .keys()
            .copied()
            .filter(|id| *id != except)
            .collect::<Vec<_>>();
        for id in ids {
            let _ = self.send_unreliable(id, packet.clone());
        }
    }

    pub fn disconnect_player(&mut self, player_id: u32) {
        if let Some(player) = self.players.get(&player_id)
            && let Some(event) = self.reject(player.peer)
        {
            self.forced_events.push(event);
        }
    }

    /// Updates the replicated display name after the platform has accepted a
    /// `SetName` request. Names are intentionally not changed merely because
    /// a packet decoded successfully: the platform owns policy and auditing.
    pub fn set_player_name(&mut self, player_id: u32, name: impl Into<String>) -> bool {
        let name = name.into();
        if self
            .players
            .get(&player_id)
            .is_some_and(|player| player.name == name)
        {
            return false;
        }
        let Some(packet) = wire::encode_player_name(player_id, &name) else {
            return false;
        };
        let Some(player) = self.players.get_mut(&player_id) else {
            return false;
        };
        player.name = name;
        self.broadcast_reliable(packet);
        true
    }

    /// Updates the replicated cosmetic appearance after platform validation.
    pub fn set_player_appearance(&mut self, player_id: u32, appearance: impl Into<String>) -> bool {
        let appearance = appearance.into();
        let Some(packet) = wire::encode_player_appearance(player_id, &appearance) else {
            return false;
        };
        let Some(player) = self.players.get_mut(&player_id) else {
            return false;
        };
        player.appearance = appearance;
        self.broadcast_reliable(packet);
        true
    }

    pub fn send_time_pong(&mut self, player_id: u32, client_ms: u64) -> bool {
        self.send_reliable(player_id, wire::encode_time_pong(client_ms, self.now_ms()))
    }

    fn send(&mut self, player_id: u32, channel: u8, payload: Vec<u8>, kind: PacketKind) -> bool {
        let Some(peer_id) = self.players.get(&player_id).map(|player| player.peer) else {
            return false;
        };
        let packet = Packet::new(payload, kind);
        self.host
            .get_peer_mut(peer_id)
            .is_some_and(|peer| peer.send(channel, &packet).is_ok())
    }

    fn admit_pending(
        &mut self,
        peer: PeerID,
        channel: u8,
        data: &[u8],
        output: &mut Vec<TransportEvent>,
    ) {
        if channel != CHANNEL_CONTROL {
            if let Some(event) = self.reject(peer) {
                output.push(event);
            }
            return;
        }
        let token = decode_authenticate(data);
        let identity = token.and_then(|token| self.admission.as_ref()?.as_ref()(&token));
        let Some(identity) =
            identity.filter(|identity| !identity.is_empty() && identity.len() <= 256)
        else {
            if let Some(event) = self.reject(peer) {
                output.push(event);
            }
            return;
        };
        self.pending.remove(&peer);
        if let Some(event) = self.accept(peer, identity) {
            output.push(event);
        }
    }

    fn accept(&mut self, peer: PeerID, identity: String) -> Option<TransportEvent> {
        let id = self.next_id()?;
        let player = Player {
            id,
            peer,
            name: format!("Player {id}"),
            identity: identity.clone(),
            appearance: String::new(),
        };
        self.players.insert(id, player);
        self.peer_players.insert(peer, id);
        if self.session.host_id == 0 {
            self.session.host_id = id;
        }
        self.session.player_count = self.players.len() as u32;
        self.sync_new_player(id);
        self.broadcast_player_event(wire::PacketType::PlayerJoined, id);
        Some(TransportEvent::Connected {
            player_id: id,
            identity,
        })
    }

    fn disconnect(&mut self, peer: PeerID) -> Option<TransportEvent> {
        let id = self.peer_players.remove(&peer)?;
        self.players.remove(&id)?;
        if self.session.host_id == id {
            self.session.host_id = self.players.keys().copied().min().unwrap_or(0);
        }
        self.session.player_count = self.players.len() as u32;
        if self.players.is_empty() && !self.managed {
            self.session.map_epoch = 0;
            self.session.map_id.clear();
        }
        self.broadcast_player_event(wire::PacketType::PlayerLeft, id);
        self.broadcast_session();
        Some(TransportEvent::Disconnected { player_id: id })
    }

    fn handle_packet(
        &mut self,
        peer: PeerID,
        channel: u8,
        data: &[u8],
        output: &mut Vec<TransportEvent>,
    ) {
        let Some(&player_id) = self.peer_players.get(&peer) else {
            if let Some(event) = self.reject(peer) {
                output.push(event);
            }
            return;
        };
        let Some(header) = wire::header(data) else {
            if let Some(event) = self.reject(peer) {
                output.push(event);
            }
            return;
        };
        let event = match header.packet_type {
            wire::PacketType::ClientTransform if channel == CHANNEL_GAMEPLAY => {
                wire::ClientTransformPacket::decode(data).and_then(|packet| {
                    (wire::validation::valid_transform(
                        packet.origin_x,
                        packet.origin_y,
                        packet.origin_z,
                        packet.pos_x,
                        packet.pos_y,
                        packet.pos_z,
                        packet.pitch,
                        packet.yaw,
                        packet.roll,
                    ) && wire::validation::valid_vehicle_animation(&packet.animation)
                        && (packet.progress == -1.0
                            || (packet.progress.is_finite()
                                && (0.0..=1.0).contains(&packet.progress)))
                        && packet.camera.is_none_or(|camera| {
                            wire::validation::valid_camera_pose(
                                &camera,
                                [packet.origin_x, packet.origin_y, packet.origin_z],
                                [packet.pos_x, packet.pos_y, packet.pos_z],
                            )
                        }))
                    .then_some(TransportEvent::Transform { player_id, packet })
                })
            }
            wire::PacketType::Ready => wire::decode_match_action(data, wire::PacketType::Ready)
                .map(|(round_id, generation)| TransportEvent::Ready {
                    player_id,
                    round_id,
                    generation,
                }),
            wire::PacketType::Retry => wire::decode_match_action(data, wire::PacketType::Retry)
                .map(|(round_id, generation)| TransportEvent::Retry {
                    player_id,
                    round_id,
                    generation,
                }),
            wire::PacketType::DevTeleport => wire::DevTeleportRequest::decode(data)
                .map(|request| TransportEvent::DevTeleport { player_id, request }),
            wire::PacketType::Finish => wire::decode_match_action(data, wire::PacketType::Finish)
                .map(|(round_id, generation)| TransportEvent::Finish {
                    player_id,
                    round_id,
                    generation,
                }),
            wire::PacketType::Death => wire::decode_match_action(data, wire::PacketType::Death)
                .map(|(round_id, generation)| TransportEvent::Death {
                    player_id,
                    round_id,
                    generation,
                }),
            wire::PacketType::NativeNotReady => {
                wire::decode_match_action(data, wire::PacketType::NativeNotReady).map(
                    |(round_id, generation)| TransportEvent::NativeNotReady {
                        player_id,
                        round_id,
                        generation,
                    },
                )
            }
            wire::PacketType::SetName => {
                wire::decode_set_name(data).map(|name| TransportEvent::SetName {
                    player_id,
                    name: name.to_owned(),
                })
            }
            wire::PacketType::SetAppearance => {
                wire::decode_set_appearance(data).map(|appearance| TransportEvent::SetAppearance {
                    player_id,
                    appearance: appearance.to_owned(),
                })
            }
            wire::PacketType::MapSelect => {
                wire::decode_map_select(data).map(|map_id| TransportEvent::MapSelect {
                    player_id,
                    map_id: map_id.to_owned(),
                })
            }
            wire::PacketType::SetRules => wire::decode_set_rules(data)
                .map(|rules| TransportEvent::SetRules { player_id, rules }),
            wire::PacketType::TimePing if channel == CHANNEL_GAMEPLAY => {
                wire::decode_time_ping(data).map(|client_ms| TransportEvent::TimePing {
                    player_id,
                    client_ms,
                })
            }
            _ => None,
        };
        // Every control packet is reliable. Gameplay transforms and pings use
        // channel zero and are intentionally lossy.
        let expected = matches!(
            header.packet_type,
            wire::PacketType::ClientTransform | wire::PacketType::TimePing
        )
        .then_some(CHANNEL_GAMEPLAY)
        .unwrap_or(CHANNEL_CONTROL);
        if channel != expected || event.is_none() {
            if let Some(event) = self.reject(peer) {
                output.push(event);
            }
            return;
        }
        output.push(event.expect("checked above"));
    }

    fn sync_new_player(&mut self, id: u32) {
        let Some(player) = self.players.get(&id).cloned() else {
            return;
        };
        let snapshot = self
            .players
            .values()
            .filter(|other| other.id != id)
            .cloned()
            .collect::<Vec<_>>();
        let _ = self.send_reliable(id, wire::encode_welcome(id, self.session.player_count));
        if let Some(packet) = wire::encode_player_name(id, &player.name) {
            let _ = self.send_reliable(id, packet);
        }
        for other in snapshot {
            if let Some(packet) = wire::encode_player_event(
                wire::PacketType::PlayerJoined,
                other.id,
                self.session.player_count,
            ) {
                let _ = self.send_reliable(id, packet);
            }
            if let Some(packet) = wire::encode_player_name(other.id, &other.name) {
                let _ = self.send_reliable(id, packet);
            }
            if let Some(packet) = wire::encode_player_appearance(other.id, &other.appearance) {
                let _ = self.send_reliable(id, packet);
            }
        }
        self.send_session(id);
    }

    fn broadcast_player_event(&mut self, typ: wire::PacketType, id: u32) {
        if let Some(packet) = wire::encode_player_event(typ, id, self.session.player_count) {
            self.broadcast_reliable(packet);
        }
    }

    fn send_session(&mut self, player_id: u32) {
        if let Some(packet) = wire::encode_session_state(
            self.session.host_id,
            self.session.player_count,
            self.session.map_epoch,
            &self.session.map_id,
            self.session.rules,
        ) {
            let _ = self.send_reliable(player_id, packet);
        }
    }

    fn broadcast_session(&mut self) {
        if let Some(packet) = wire::encode_session_state(
            self.session.host_id,
            self.session.player_count,
            self.session.map_epoch,
            &self.session.map_id,
            self.session.rules,
        ) {
            self.broadcast_reliable(packet);
        }
    }

    fn next_id(&mut self) -> Option<u32> {
        for _ in 0..u32::MAX {
            let id = self.next_player_id;
            self.next_player_id = self.next_player_id.wrapping_add(1).max(1);
            if !self.players.contains_key(&id) {
                return Some(id);
            }
        }
        None
    }

    fn expire_pending(&mut self, now: Instant) {
        let expired = self
            .pending
            .iter()
            .filter_map(|(&peer, &since)| {
                (now.duration_since(since) >= PENDING_ADMISSION_TIMEOUT).then_some(peer)
            })
            .collect::<Vec<_>>();
        for peer in expired {
            self.reject(peer);
        }
    }

    fn reject(&mut self, peer: PeerID) -> Option<TransportEvent> {
        self.pending.remove(&peer);
        let event = self.disconnect(peer);
        if let Some(peer) = self.host.get_peer_mut(peer) {
            peer.disconnect_now(0);
        }
        event
    }

    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

fn decode_authenticate(data: &[u8]) -> Option<String> {
    wire::decode_authenticate(data).map(ToOwned::to_owned)
}
