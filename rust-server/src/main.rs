use std::{
    env, fs, io,
    net::{SocketAddr, ToSocketAddrs},
    path::PathBuf,
};

use runwaymp_server::{
    operator::{MasterConfig, run_master},
    relay::{RelayConfig, run_relay},
};
use serde::Deserialize;
use serde_json::{Map, Value};

const HELP: &str = "RunwayMP server\n\
    --role relay|master           default relay\n\
    --config PATH                 optional JSON config; empty disables file loading\n\
    --http-address HOST:PORT      public master HTTP requires TLS\n\
    --enet-port PORT              legacy relay UDP port\n\
    --catalog PATH                approved map catalog for master\n\
    --advertise-host HOST         worker endpoint advertised to clients\n\
    --worker-base-port PORT       first UDP worker port\n\
    --max-rooms COUNT             managed worker capacity\n\
    --admission-key-file PATH     master signing key\n\
    --steam-helper PATH           operator Steam verifier executable\n\
    --local-dev-auth              only on loopback HTTP and loopback UDP\n\
    --tls-cert PATH --tls-key PATH master TLS PEM certificate and key\n\
    --content-dir PATH            verified custom map files\n\
    --content-origin URL          advertised root origin of owned content\n\
    --content-budget-bytes N      in-memory limit for approved content\n\
    --name NAME --max-players N   relay identity and capacity\n\
    --deleter-enabled=BOOL --timer-enabled=BOOL --car-bumps-enabled=BOOL\n";

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    role: String,
    http_address: String,
    enet_port: u16,
    catalog_path: PathBuf,
    advertise_host: String,
    worker_base_port: u16,
    max_rooms: usize,
    admission_key_path: PathBuf,
    steam_helper_path: PathBuf,
    local_dev_auth: bool,
    tls_cert_path: PathBuf,
    tls_key_path: PathBuf,
    content_dir: PathBuf,
    content_origin: String,
    content_budget_bytes: u64,
    server_name: String,
    max_players: usize,
    deleter_enabled: bool,
    timer_enabled: bool,
    car_bumps_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            role: "relay".into(),
            http_address: ":3000".into(),
            enet_port: 7777,
            catalog_path: PathBuf::new(),
            advertise_host: String::new(),
            worker_base_port: 28_000,
            max_rooms: 32,
            admission_key_path: PathBuf::new(),
            steam_helper_path: PathBuf::new(),
            local_dev_auth: false,
            tls_cert_path: PathBuf::new(),
            tls_key_path: PathBuf::new(),
            content_dir: PathBuf::new(),
            content_origin: String::new(),
            content_budget_bytes: 1 << 30,
            server_name: "Public Runway Server".into(),
            max_players: 32,
            deleter_enabled: true,
            timer_enabled: true,
            car_bumps_enabled: false,
        }
    }
}

const OPTIONS: &[(&str, &str)] = &[
    ("role", "role"),
    ("http-address", "http_address"),
    ("enet-port", "enet_port"),
    ("catalog", "catalog_path"),
    ("advertise-host", "advertise_host"),
    ("worker-base-port", "worker_base_port"),
    ("max-rooms", "max_rooms"),
    ("admission-key-file", "admission_key_path"),
    ("steam-helper", "steam_helper_path"),
    ("local-dev-auth", "local_dev_auth"),
    ("tls-cert", "tls_cert_path"),
    ("tls-key", "tls_key_path"),
    ("content-dir", "content_dir"),
    ("content-origin", "content_origin"),
    ("content-budget-bytes", "content_budget_bytes"),
    ("name", "server_name"),
    ("max-players", "max_players"),
    ("deleter-enabled", "deleter_enabled"),
    ("timer-enabled", "timer_enabled"),
    ("car-bumps-enabled", "car_bumps_enabled"),
];

fn is_bool(field: &str) -> bool {
    matches!(
        field,
        "local_dev_auth" | "deleter_enabled" | "timer_enabled" | "car_bumps_enabled"
    )
}

fn parse_value(field: &str, value: String) -> io::Result<Value> {
    if is_bool(field) {
        return value
            .parse::<bool>()
            .map(Value::Bool)
            .map_err(|_| invalid(format!("invalid boolean for {field}")));
    }
    if matches!(
        field,
        "enet_port" | "worker_base_port" | "max_rooms" | "max_players" | "content_budget_bytes"
    ) {
        return value
            .parse::<u64>()
            .map(|v| Value::Number(v.into()))
            .map_err(|_| invalid(format!("invalid number for {field}")));
    }
    Ok(Value::String(value))
}

fn config(args: Vec<String>) -> io::Result<Config> {
    let mut file = None;
    let mut flags = Map::new();
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let flag = match flag.as_str() {
            "-p" => "--enet-port",
            "-n" => "--name",
            "-m" => "--max-players",
            other => other,
        };
        let flag = flag
            .strip_prefix("--")
            .ok_or_else(|| invalid("expected a server flag"))?;
        let (name, value) = flag
            .split_once('=')
            .map_or((flag, None), |(name, value)| (name, Some(value.to_owned())));
        if name == "config" {
            file = Some(
                value
                    .or_else(|| args.next())
                    .ok_or_else(|| invalid("missing config path"))?,
            );
            continue;
        }
        let &(_, field) = OPTIONS
            .iter()
            .find(|(option, _)| *option == name)
            .ok_or_else(|| invalid(format!("unknown flag --{name}")))?;
        let value = if is_bool(field) {
            value.unwrap_or_else(|| "true".into())
        } else {
            value
                .or_else(|| args.next())
                .ok_or_else(|| invalid(format!("missing value for --{name}")))?
        };
        flags.insert(field.into(), parse_value(field, value)?);
    }
    let mut merged = Map::new();
    if file.as_deref() != Some("") {
        let explicit = file.is_some();
        let path = file.as_deref().unwrap_or("server.json");
        match fs::read(path) {
            Ok(bytes) if bytes.len() <= 64 * 1024 => {
                merged = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            }
            Ok(_) => return Err(invalid("server config is too large")),
            Err(error) if !explicit && error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for &(_, field) in OPTIONS {
        let key = format!("RUNWAYMP_{}", field.to_ascii_uppercase());
        if let Ok(value) = env::var(key) {
            merged.insert(field.into(), parse_value(field, value)?);
        }
    }
    merged.extend(flags);
    serde_json::from_value(Value::Object(merged)).map_err(io::Error::other)
}

fn address(input: &str) -> io::Result<SocketAddr> {
    let input = if input.starts_with(':') {
        format!("0.0.0.0{input}")
    } else {
        input.to_owned()
    };
    input
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| invalid("HTTP listen address did not resolve"))
}

fn optional_path(path: PathBuf) -> Option<PathBuf> {
    (!path.as_os_str().is_empty()).then_some(path)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn run(config: Config) -> io::Result<()> {
    let http_address = address(&config.http_address)?;
    match config.role.as_str() {
        "master" => {
            let tls = match (
                optional_path(config.tls_cert_path),
                optional_path(config.tls_key_path),
            ) {
                (Some(cert), Some(key)) => Some((cert, key)),
                (None, None) => None,
                _ => return Err(invalid("master TLS requires both certificate and key")),
            };
            run_master(MasterConfig {
                address: http_address,
                local_dev_auth: config.local_dev_auth,
                advertise_host: config.advertise_host,
                worker_base_port: config.worker_base_port,
                max_rooms: config.max_rooms,
                catalog_path: config.catalog_path,
                content_dir: optional_path(config.content_dir),
                content_origin: (!config.content_origin.is_empty())
                    .then_some(config.content_origin),
                content_budget_bytes: config.content_budget_bytes,
                admission_key: config.admission_key_path,
                steam_helper: optional_path(config.steam_helper_path),
                tls,
            })
        }
        "relay" => {
            let rules = u8::from(config.deleter_enabled)
                | (u8::from(config.timer_enabled) << 1)
                | (u8::from(config.car_bumps_enabled) << 2);
            run_relay(RelayConfig {
                http_address,
                enet_port: config.enet_port,
                name: config.server_name,
                max_players: config.max_players,
                rules,
            })
        }
        _ => Err(invalid("role must be relay or master")),
    }
}

fn main() -> std::process::ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{HELP}");
        return std::process::ExitCode::SUCCESS;
    }
    match config(args).and_then(run) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("RunwayMP server: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
