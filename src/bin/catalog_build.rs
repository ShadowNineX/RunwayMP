//! Builds an approved Go platform catalog from read-only inventory snapshots.

use runwaymp::services::catalog::{
    self, ApprovalMetadata, BuildOptions, CampaignCandidate, OnlineCandidate,
};
use std::{
    env,
    fs::{self, File},
    io::Read,
    path::PathBuf,
};

const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;

enum Command {
    Build {
        campaign: PathBuf,
        online: Option<PathBuf>,
        approvals: PathBuf,
        content_base_url: Option<String>,
        allow_loopback_http: bool,
    },
    Template {
        campaign: PathBuf,
        online: Option<PathBuf>,
    },
}

fn usage() -> ! {
    eprintln!(
        "usage: catalog_build (--campaign <inventory.json> [--online <inventory.json>] --approvals <metadata.json> [--content-base-url <https-url>] [--allow-loopback-http] | metadata-template --campaign <inventory.json> [--online <inventory.json>])"
    );
    std::process::exit(2)
}

fn bounded(path: &PathBuf) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
    if metadata.len() > MAX_INPUT_BYTES {
        return Err(format!("{} exceeds input limit", path.display()));
    }
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!("{} exceeds input limit", path.display()));
    }
    Ok(bytes)
}
fn parse<T: serde::de::DeserializeOwned>(path: &PathBuf, label: &str) -> Result<T, String> {
    serde_json::from_slice(&bounded(path)?)
        .map_err(|error| format!("cannot parse {label} {}: {error}", path.display()))
}
fn parse_args() -> Command {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let template = args.first().is_some_and(|v| v == "metadata-template");
    let mut index = usize::from(template);
    let mut campaign = None;
    let mut online = None;
    let mut approvals = None;
    let mut content_base_url = None;
    let mut allow_loopback_http = false;
    while index < args.len() {
        let flag = args[index].to_string_lossy();
        index += 1;
        if flag == "--allow-loopback-http" && !template {
            if allow_loopback_http {
                usage()
            }
            allow_loopback_http = true;
            continue;
        }
        let Some(value) = args.get(index) else {
            usage()
        };
        index += 1;
        match flag.as_ref() {
            "--campaign" => campaign = Some(PathBuf::from(value)),
            "--online" => online = Some(PathBuf::from(value)),
            "--approvals" if !template => approvals = Some(PathBuf::from(value)),
            "--content-base-url" if !template => {
                content_base_url = Some(value.to_string_lossy().into_owned())
            }
            _ => usage(),
        }
    }
    let Some(campaign) = campaign else { usage() };
    if template {
        if approvals.is_some() || content_base_url.is_some() {
            usage()
        };
        Command::Template { campaign, online }
    } else {
        Command::Build {
            campaign,
            online,
            approvals: approvals.unwrap_or_else(|| usage()),
            content_base_url,
            allow_loopback_http,
        }
    }
}
fn main() {
    let result = match parse_args() {
        Command::Template { campaign, online } => {
            let campaign: Result<Vec<CampaignCandidate>, _> =
                parse(&campaign, "campaign inventory");
            let online: Result<Vec<OnlineCandidate>, _> = online
                .as_ref()
                .map_or(Ok(Vec::new()), |path| parse(path, "online inventory"));
            campaign
                .and_then(|campaign| {
                    online.and_then(|online| catalog::metadata_template(&campaign, &online))
                })
                .and_then(|value| {
                    serde_json::to_string_pretty(&value)
                        .map_err(|_| "cannot serialize metadata template".into())
                })
        }
        Command::Build {
            campaign,
            online,
            approvals,
            content_base_url,
            allow_loopback_http,
        } => {
            let campaign: Result<Vec<CampaignCandidate>, _> =
                parse(&campaign, "campaign inventory");
            let online: Result<Vec<OnlineCandidate>, _> = online
                .as_ref()
                .map_or(Ok(Vec::new()), |path| parse(path, "online inventory"));
            let approvals: Result<ApprovalMetadata, _> = parse(&approvals, "approval metadata");
            campaign
                .and_then(|campaign| {
                    online.and_then(|online| {
                        approvals.and_then(|approvals| {
                            catalog::build_catalog(
                                &campaign,
                                &online,
                                &approvals,
                                BuildOptions {
                                    content_base_url: content_base_url.as_deref(),
                                    allow_loopback_http,
                                },
                            )
                        })
                    })
                })
                // This is the exact compact representation bounded by
                // `build_catalog` for Go's 16 MiB catalog reader.
                .and_then(|value| {
                    serde_json::to_string(&value).map_err(|_| "cannot serialize catalog".into())
                })
        }
    };
    match result {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("catalog_build: {error}");
            std::process::exit(1);
        }
    }
}
