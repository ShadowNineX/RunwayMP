//! Read-only inventory of campaign levels referenced by Neodash's cooked UI.
//!
//! This command produces observations for an approval workflow; it never
//! writes to the game directory and it does not approve any content itself.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const MAX_LEVEL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_WIDGET_BYTES: u64 = 32 * 1024 * 1024;
const PINNED_CAMPAIGN_COUNT: usize = 73;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Candidate {
    real_id: String,
    native_id: String,
    display_name: String,
}

#[derive(Debug, Serialize, Eq, PartialEq)]
struct Campaign {
    real_id: String,
    native_id: String,
    display_name: String,
    path: String,
    sha256: String,
    bytes: u64,
    approval_required: bool,
}

fn prefixed<'a>(object: &'a serde_json::Map<String, Value>, prefix: &str) -> Option<&'a Value> {
    object
        .iter()
        .find_map(|(key, value)| key.starts_with(prefix).then_some(value))
}

fn valid_native_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn campaign_candidates(widget: &Path) -> Result<Vec<Candidate>, String> {
    let bytes = read_bounded(widget, MAX_WIDGET_BYTES, "widget")?;
    let values: Vec<Value> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse widget {}: {error}", widget.display()))?;
    let mut unique = BTreeMap::new();
    let mut real_ids = BTreeMap::new();
    for value in values {
        if value.get("Type").and_then(Value::as_str) != Some("WIDGET_campaignButton_C") {
            continue;
        }
        let Some(index) = value
            .get("Properties")
            .and_then(|value| value.get("levelIndex"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        if prefixed(index, "isCampaign_").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let x_index = prefixed(index, "Xindex_")
            .and_then(Value::as_i64)
            .ok_or_else(|| "campaign widget has no valid Xindex identifier".to_owned())?;
        let y_index = match prefixed(index, "Yindex_") {
            Some(value) => Some(
                value
                    .as_i64()
                    .ok_or_else(|| "campaign widget has no valid Yindex identifier".to_owned())?,
            ),
            None => None,
        };
        // X coordinates repeat across campaign rows. The cooked levelIndex
        // coordinate is the pair; a missing Y is distinct from numeric zero.
        let real_id = format!(
            "{x_index}:{}",
            y_index.map_or_else(|| "none".to_owned(), |value| value.to_string())
        );
        let native_id = prefixed(index, "levelName_")
            .and_then(Value::as_str)
            .filter(|value| valid_native_id(value))
            .ok_or_else(|| "campaign widget has no native level name".to_owned())?
            .to_owned();
        let display_name = prefixed(index, "levelDisplayName_")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "campaign widget has no display name".to_owned())?
            .to_owned();
        let candidate = Candidate {
            real_id,
            native_id: native_id.clone(),
            display_name,
        };
        match real_ids.insert(candidate.real_id.clone(), native_id.clone()) {
            Some(previous_native) if previous_native != candidate.native_id => {
                return Err(format!(
                    "campaign widget assigns coordinate {} to both {} and {}",
                    candidate.real_id, previous_native, candidate.native_id
                ));
            }
            _ => {}
        }
        match unique.insert(native_id, candidate.clone()) {
            Some(previous) if previous != candidate => {
                return Err(format!(
                    "campaign widget assigns conflicting identities to {}",
                    candidate.native_id
                ));
            }
            _ => {}
        }
    }
    if unique.is_empty() {
        return Err("campaign widget contains no campaign buttons".into());
    }
    Ok(unique.into_values().collect())
}

fn read_bounded(path: &Path, limit: u64, kind: &str) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("cannot inspect {kind} {}: {error}", path.display()))?;
    if metadata.len() > limit {
        return Err(format!("{kind} {} exceeds size limit", path.display()));
    }
    let file = File::open(path)
        .map_err(|error| format!("cannot open {kind} {}: {error}", path.display()))?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {kind} {}: {error}", path.display()))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{kind} {} exceeds size limit", path.display()));
    }
    Ok(bytes)
}

fn hash_file(path: &Path) -> Result<(String, u64), String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("cannot inspect level {}: {error}", path.display()))?;
    let bytes = metadata.len();
    if bytes == 0 || bytes > MAX_LEVEL_BYTES {
        return Err(format!("level {} has invalid size {bytes}", path.display()));
    }
    let mut file = File::open(path)
        .map_err(|error| format!("cannot open level {}: {error}", path.display()))?;
    let mut hash = Sha256::new();
    let mut read = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read level {}: {error}", path.display()))?;
        if count == 0 {
            break;
        }
        read = read.saturating_add(count as u64);
        if read > MAX_LEVEL_BYTES {
            return Err(format!("level {} exceeds size limit", path.display()));
        }
        hash.update(&buffer[..count]);
    }
    if read != bytes {
        return Err(format!("level {} changed while being read", path.display()));
    }
    Ok((format!("{:x}", hash.finalize()), bytes))
}

fn campaign(widget: &Path, levels: &Path, expected_count: usize) -> Result<Vec<Campaign>, String> {
    if !levels.is_dir() {
        return Err(format!("levels directory is missing: {}", levels.display()));
    }
    if expected_count == 0 {
        return Err("expected campaign count must be positive".into());
    }
    let candidates = campaign_candidates(widget)?;
    if candidates.len() != expected_count {
        return Err(format!(
            "campaign widget contains {} unique campaign levels; expected {expected_count}",
            candidates.len()
        ));
    }
    candidates
        .into_iter()
        .map(|candidate| {
            let path = levels.join(format!("{}.csv", candidate.native_id));
            let (sha256, bytes) = hash_file(&path)?;
            Ok(Campaign {
                real_id: candidate.real_id,
                native_id: candidate.native_id,
                display_name: candidate.display_name,
                path: path.display().to_string(),
                sha256,
                bytes,
                approval_required: true,
            })
        })
        .collect()
}

fn usage() -> ! {
    eprintln!(
        "usage: catalog_inventory campaign <widget-json> <levels-directory> [expected-count]"
    );
    std::process::exit(2)
}

fn main() {
    let mut args = env::args_os();
    let _ = args.next();
    if args.next().as_deref() != Some(std::ffi::OsStr::new("campaign")) {
        usage();
    }
    let Some(widget) = args.next().map(PathBuf::from) else {
        usage();
    };
    let Some(levels) = args.next().map(PathBuf::from) else {
        usage();
    };
    let expected_count = match args.next() {
        None => PINNED_CAMPAIGN_COUNT,
        Some(value) => match value.to_string_lossy().parse::<usize>() {
            Ok(value) if value > 0 => value,
            _ => usage(),
        },
    };
    if args.next().is_some() {
        usage();
    }
    match campaign(&widget, &levels, expected_count) {
        Ok(records) => println!("{}", serde_json::to_string(&records).unwrap()),
        Err(error) => {
            eprintln!("catalog_inventory: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/bin/catalog_inventory.rs"]
mod tests;
