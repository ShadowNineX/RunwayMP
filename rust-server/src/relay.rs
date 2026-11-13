//! Legacy development relay with the existing status API and host-only rules.

use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use runwaymp_protocol::{self as wire, PlayerPacket};
use serde_json::{Value, json};

use crate::{
    bumps::{BumpPlayer, BumpSolver},
    http::{self, Response},
    movement::{MovementAuthority, MovementOutcome},
    transport::{Session, Transport, TransportConfig, TransportEvent},
};

pub struct RelayConfig {
    pub http_address: SocketAddr,
    pub enet_port: u16,
    pub name: String,
    pub max_players: usize,
    pub rules: u8,
}

#[derive(Default)]
struct RelayPlayer {
    name: String,
    appearance: String,
    transform: Option<PlayerPacket>,
}

#[derive(Default)]
struct RelayView {
    session: Session,
    players: BTreeMap<u32, RelayPlayer>,
}

pub fn run_relay(config: RelayConfig) -> io::Result<()> {
    if config.enet_port == 0
        || !(2..=4095).contains(&config.max_players)
        || config.name.trim().is_empty()
        || config.name.len() > 80
        || config.rules & !wire::VALID_RULES_MASK != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relay port, name, rules or player capacity",
        ));
    }
    let listener = TcpListener::bind(config.http_address)?;
    let view = Arc::new(RwLock::new(RelayView::default()));
    let worker_view = Arc::clone(&view);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let bind_ip = if config.http_address.ip().is_loopback() {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let listen = SocketAddr::from((bind_ip, config.enet_port));
    let max_players = config.max_players;
    let rules = config.rules;
    let worker =
        thread::Builder::new().name("runwaymp-relay".into()).spawn(
            move || match Transport::bind(TransportConfig {
                listen,
                max_players,
                admission: None,
            }) {
                Ok(transport) => {
                    if ready_tx.send(Ok(())).is_ok() {
                        run_transport(transport, rules, worker_view, worker_stop);
                    }
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            },
        )?;
    ready_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(io::Error::other)??;
    eprintln!(
        "[RunwayMP] Relay listening on {listen}; status on {}",
        listener.local_addr()?
    );
    let result = http::serve(
        listener,
        None,
        Duration::from_secs(15),
        Arc::new(move |request| {
            if request.head.method().as_str() != "GET" {
                return Response::error(405, "GET required");
            }
            let Ok(view) = view.read() else {
                return Response::error(503, "relay unavailable");
            };
            let session = &view.session;
            let mut data = json!({"host_id":session.host_id,"active_map_id":session.map_id,"map_epoch":session.map_epoch});
            match request.head.uri().path() {
                "/" => {
                    data["status"] = "online".into();
                    data["server"] = config.name.clone().into();
                    data["version"] = "2.0.0".into();
                    add_rules(&mut data, session.rules);
                }
                "/api/status" => {
                    data["status"] = "running".into();
                    data["player_count"] = session.player_count.into();
                    data["lobby_count"] = 1.into();
                    data["enet_port"] = config.enet_port.into();
                    data["map_state"] = if session.map_id.is_empty() {
                        "no_active_map"
                    } else {
                        "active"
                    }
                    .into();
                    add_rules(&mut data, session.rules);
                }
                "/api/session" => {
                    data["player_count"] = session.player_count.into();
                    data["rules"] = session.rules.into();
                }
                "/api/players" => {
                    data = view
                        .players
                        .iter()
                        .map(|(&id, player)| player_json(id, player))
                        .collect::<Vec<_>>()
                        .into();
                }
                "/api/lobbies" => {
                    data = json!([{"id":"main","name":config.name,"host_id":session.host_id,"map_name":session.map_id,
                    "map_epoch":session.map_epoch,"max_players":config.max_players,"player_count":session.player_count,
                    "player_ids":view.players.keys().collect::<Vec<_>>() }]);
                }
                _ => return Response::error(404, "unknown route"),
            }
            Response::json(200, data)
        }),
    );
    stop.store(true, Ordering::Release);
    let _ = worker.join();
    result
}

fn run_transport(
    mut transport: Transport,
    rules: u8,
    view: Arc<RwLock<RelayView>>,
    stop: Arc<AtomicBool>,
) {
    transport.set_session("", rules);
    let mut started = Instant::now();
    let mut last_clock = Instant::now();
    let mut clock_sequence = 0_u32;
    let mut movement = MovementAuthority::new();
    let mut bump_players = BTreeMap::<u32, BumpPlayer>::new();
    let mut bumps = BumpSolver::new(rules, 0, started);
    while !stop.load(Ordering::Acquire) {
        let events = transport.poll();
        if let Ok(mut view) = view.write() {
            for event in events {
                match event {
                    TransportEvent::Connected { player_id, .. } => {
                        movement.add_player(player_id);
                        view.players.insert(
                            player_id,
                            RelayPlayer {
                                name: format!("Player {player_id}"),
                                ..RelayPlayer::default()
                            },
                        );
                    }
                    TransportEvent::Disconnected { player_id } => {
                        movement.remove_player(player_id);
                        bump_players.remove(&player_id);
                        bumps.forget_player(player_id);
                        view.players.remove(&player_id);
                        if view.players.is_empty() {
                            movement.clear_active_map();
                        }
                    }
                    TransportEvent::SetName { player_id, name } => {
                        if movement.allow_packet(player_id, true, transport.now_ms())
                            && transport.set_player_name(player_id, name.clone())
                            && let Some(player) = view.players.get_mut(&player_id)
                        {
                            player.name = name;
                        }
                    }
                    TransportEvent::SetAppearance {
                        player_id,
                        appearance,
                    } => {
                        if movement.allow_packet(player_id, true, transport.now_ms())
                            && transport.set_player_appearance(player_id, appearance.clone())
                            && let Some(player) = view.players.get_mut(&player_id)
                        {
                            player.appearance = appearance;
                        }
                    }
                    TransportEvent::MapSelect { player_id, map_id }
                        if player_id == transport.session().host_id
                            && movement.allow_packet(player_id, true, transport.now_ms()) =>
                    {
                        let epoch = transport.session().map_epoch;
                        transport.set_session(map_id, transport.session().rules);
                        if epoch != transport.session().map_epoch {
                            started = Instant::now();
                            clock_sequence = 0;
                            let session = transport.session();
                            if session.map_id.is_empty() {
                                movement.clear_active_map();
                            } else {
                                movement.set_active_map(session.map_epoch);
                            }
                            bumps.set_epoch(session.map_epoch, started);
                            bump_players.clear();
                            for player in view.players.values_mut() {
                                player.transform = None;
                            }
                        }
                    }
                    TransportEvent::SetRules { player_id, rules }
                        if player_id == transport.session().host_id
                            && movement.allow_packet(player_id, true, transport.now_ms()) =>
                    {
                        transport.set_session(transport.session().map_id.clone(), rules);
                        bumps.set_rules(rules);
                    }
                    TransportEvent::Transform { player_id, packet }
                        if !transport.session().map_id.is_empty()
                            && packet.map_epoch == transport.session().map_epoch
                            && packet.round_id == 0
                            && packet.spawn_generation == 0 =>
                    {
                        let now_ms = transport.now_ms();
                        if !movement.allow_packet(player_id, false, now_ms) {
                            continue;
                        }
                        match movement.apply(player_id, packet, now_ms) {
                            MovementOutcome::Accepted { authoritative } => {
                                if let Some(player) = view.players.get_mut(&player_id) {
                                    player.transform = Some(authoritative);
                                }
                                transport
                                    .broadcast_unreliable_except(player_id, authoritative.encode());
                                if transport.session().rules & wire::CAR_BUMPS_ENABLED != 0
                                    && let Some(pose) = movement.pose(player_id)
                                {
                                    let now = Instant::now();
                                    update_contact(
                                        &mut bump_players,
                                        player_id,
                                        pose.world,
                                        authoritative.map_epoch,
                                        authoritative.animation.flags,
                                        now,
                                    );
                                    for bump in bumps.find_bumps(player_id, &mut bump_players, now)
                                    {
                                        transport
                                            .send_reliable(bump.player_id, bump.packet.encode());
                                    }
                                }
                            }
                            MovementOutcome::Rejected {
                                correction: Some(correction),
                            } => {
                                transport.send_reliable_gameplay(player_id, correction.encode());
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            view.session = transport.session().clone();
        }
        if !transport.session().map_id.is_empty()
            && last_clock.elapsed() >= Duration::from_millis(250)
        {
            last_clock = Instant::now();
            clock_sequence = clock_sequence.wrapping_add(1).max(1);
            transport.broadcast_reliable(
                wire::LevelClockPacket {
                    map_epoch: transport.session().map_epoch,
                    event_sequence: clock_sequence,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                }
                .encode(),
            );
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn update_contact(
    players: &mut BTreeMap<u32, BumpPlayer>,
    id: u32,
    world: [f64; 3],
    epoch: u32,
    flags: u32,
    now: Instant,
) {
    let wait = Duration::from_millis(750);
    let Some(player) = players.get_mut(&id) else {
        let mut first = BumpPlayer::validated(epoch, world, now);
        first.has_previous = false;
        first.coherent = false;
        first.animation_flags = flags as u8;
        first.eligible_at = now + wait;
        players.insert(id, first);
        return;
    };
    let dt = now
        .saturating_duration_since(player.last_seen)
        .as_secs_f64();
    let step = std::array::from_fn::<_, 3, _>(|axis| world[axis] - player.world[axis]);
    player.coherent = dt > 0.0
        && dt <= 0.2
        && step.iter().map(|delta| delta * delta).sum::<f64>() <= 2500.0_f64.powi(2)
        && step.iter().all(|delta| delta.abs() / dt <= 30_000.0);
    if !player.coherent || flags & 17 != 17 {
        player.eligible_at = now + wait;
    }
    player.has_previous = true;
    player.world = world;
    player.map_epoch = epoch;
    player.animation_flags = flags as u8;
    player.last_seen = now;
}

fn add_rules(json: &mut Value, rules: u8) {
    json["deleter_enabled"] = (rules & 1 != 0).into();
    json["timer_enabled"] = (rules & 2 != 0).into();
    json["car_bumps_enabled"] = (rules & 4 != 0).into();
}

fn player_json(id: u32, player: &RelayPlayer) -> Value {
    let transform = player.transform.unwrap_or_default();
    let animation = transform.animation;
    json!({"id":id,"display_name":player.name,"appearance":player.appearance,"map_epoch":transform.map_epoch,
        "origin":[transform.origin_x,transform.origin_y,transform.origin_z],"pos":[transform.pos_x,transform.pos_y,transform.pos_z],
        "rot":[transform.pitch,transform.yaw,transform.roll],"progress":transform.progress,"last_sequence":transform.sequence,
        "has_transform":player.transform.is_some(),"animation":{"WheelZ":animation.wheel_z,"WheelSpin":animation.wheel_spin,
            "WheelHover":animation.wheel_hover,"WheelSteer":animation.wheel_steer,"DriftLift":animation.drift_lift,
            "DriftBounce":animation.drift_bounce,"BodyRoll":animation.body_roll,"BodyPitch":animation.body_pitch,"Flags":animation.flags} })
}
