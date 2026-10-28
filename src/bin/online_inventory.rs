//! Explicit, read-only public CustomServer inventory command.

use runwaymp::services::custom_map_client::CustomMapClient;
use std::{env, path::PathBuf};

fn usage() -> ! {
    eprintln!(
        "usage: online_inventory <api-url> [--allow-loopback-http] [--cache-dir <directory>] [--max-total-bytes <positive>]"
    );
    std::process::exit(2)
}

fn main() {
    let mut args = env::args_os();
    let _ = args.next();
    let Some(base_url) = args.next() else {
        usage();
    };
    let mut allow_loopback_http = false;
    let mut cache_dir = None;
    let mut max_total_bytes = None;
    while let Some(argument) = args.next() {
        if argument == "--allow-loopback-http" && !allow_loopback_http {
            allow_loopback_http = true;
        } else if argument == "--cache-dir" && cache_dir.is_none() {
            cache_dir = args.next().map(PathBuf::from);
            if cache_dir.is_none() {
                usage();
            }
        } else if argument == "--max-total-bytes" && max_total_bytes.is_none() {
            max_total_bytes = args
                .next()
                .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
                .filter(|bytes| *bytes > 0);
            if max_total_bytes.is_none() {
                usage();
            }
        } else {
            usage();
        }
    }
    let base_url = base_url.to_string_lossy();
    let result = CustomMapClient::new(&base_url, allow_loopback_http)
        .and_then(|client| match max_total_bytes {
            Some(bytes) => client.with_max_total_response_bytes(bytes),
            None => Ok(client),
        })
        .and_then(|client| client.inventory(cache_dir.as_deref()))
        .and_then(|candidates| {
            serde_json::to_string(&candidates)
                .map_err(|_| "cannot serialize custom map inventory".to_owned())
        });
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("online_inventory: {error}");
            std::process::exit(1);
        }
    }
}
