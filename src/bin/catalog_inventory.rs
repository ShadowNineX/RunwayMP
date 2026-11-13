//! Read-only inventory of campaign levels referenced by Neodash's cooked UI.
//!
//! This command produces observations for an approval workflow; it never
//! writes to the game directory and it does not approve any content itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const MAX_LEVEL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_WIDGET_BYTES: u64 = 32 * 1024 * 1024;
const PINNED_CAMPAIGN_COUNT: usize = 73;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_FINISH_HALF_EXTENT: f64 = 100_000.0;
const FINISH_SCALE_TO_WORLD_UNITS: f64 = 10_000.0;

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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CampaignManifest {
    campaigns: Vec<CampaignIdentity>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CampaignIdentity {
    native_id: String,
    display_name: String,
    // FModel omits Y for the first campaign row; the committed manifest uses
    // zero for that native coordinate so fallback levelID construction is total.
    x_index: i32,
    y_index: i32,
}

#[derive(Debug, Serialize)]
struct LocalCampaignRevision {
    id: String,
    revision: String,
    build_identifier: String,
    sha256: String,
    display_name: String,
    download_url: String,
    custom_content: bool,
    max_bytes: u64,
    start: [f64; 3],
    rotation: [f32; 3],
    finish_min: [f64; 3],
    finish_max: [f64; 3],
    modes: [&'static str; 2],
    local_campaign: bool,
}

#[derive(Clone, Copy)]
struct Transform {
    origin: [f64; 3],
    rotation: [f32; 3],
    scale: [f64; 3],
}

#[derive(Clone, Copy)]
struct CampaignGeometry {
    start: Transform,
    finish_min: [f64; 3],
    finish_max: [f64; 3],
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

fn parse_transform(columns: &[&str], line: usize) -> Result<Transform, String> {
    if columns.len() < 10 {
        return Err(format!("CSV line {line} has no complete transform"));
    }
    let numbers: Vec<f64> = columns[1..10]
        .iter()
        .map(|value| value.parse::<f64>().ok().filter(|value| value.is_finite()))
        .collect::<Option<_>>()
        .ok_or_else(|| format!("CSV line {line} has a non-finite transform"))?;
    if numbers[..3].iter().any(|value| value.abs() > 10_000_000.0)
        || numbers[3..6].iter().any(|value| value.abs() > 36_000.0)
    {
        return Err(format!("CSV line {line} has an out-of-range transform"));
    }
    Ok(Transform {
        origin: [numbers[0], numbers[1], numbers[2]],
        rotation: [numbers[3] as f32, numbers[4] as f32, numbers[5] as f32],
        scale: [numbers[6], numbers[7], numbers[8]],
    })
}

fn campaign_geometry(bytes: &[u8], native_id: &str) -> Result<CampaignGeometry, String> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| format!("level {native_id} is not UTF-8 CSV"))?;
    let (mut metadata, mut vectors, mut deleter, mut placeable) = (false, false, false, false);
    let mut start = None;
    let mut finishes = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let value = raw.trim_end_matches('\r');
        if value.is_empty() {
            continue;
        }
        if value.len() > 64 * 1024 || value.as_bytes().contains(&0) {
            return Err(format!("level {native_id} has an invalid CSV line {line}"));
        }
        let columns: Vec<&str> = value
            .split(',')
            .map(|field| field.trim_matches([' ', '\t']))
            .collect();
        if columns.len() > 512 {
            return Err(format!(
                "level {native_id} has too many CSV columns on line {line}"
            ));
        }
        let kind = columns.first().copied().unwrap_or_default();
        if kind.is_empty()
            || kind.len() > 96
            || !kind
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(format!(
                "level {native_id} has an invalid CSV row kind on line {line}"
            ));
        }
        match kind {
            "metadata" => metadata = columns.len() >= 3,
            "VectorVariables" => vectors = columns.len() >= 5,
            "deleterPoints" => deleter = columns.len() >= 3,
            "startLine" => {
                if start.replace(parse_transform(&columns, line)?).is_some() {
                    return Err(format!("level {native_id} has multiple startLine markers"));
                }
            }
            "finishLine" => finishes.push(parse_transform(&columns, line)?),
            _ => {
                parse_transform(&columns, line)?;
                placeable = true;
            }
        }
    }
    if !(metadata && vectors && deleter && placeable) {
        return Err(format!("level {native_id} is not a supported level CSV"));
    }
    let start = start.ok_or_else(|| format!("level {native_id} has no startLine marker"))?;
    if finishes.is_empty() {
        return Err(format!("level {native_id} has no finishLine marker"));
    }
    let mut finish_min = [f64::INFINITY; 3];
    let mut finish_max = [f64::NEG_INFINITY; 3];
    for finish in finishes {
        // A rotated non-uniform marker can project its longest local axis onto
        // any world axis. Use one bounded, isotropic envelope per marker.
        let half_extent = finish
            .scale
            .iter()
            .map(|value| value.abs())
            .fold(0.0_f64, f64::max)
            * FINISH_SCALE_TO_WORLD_UNITS;
        if half_extent == 0.0 || half_extent > MAX_FINISH_HALF_EXTENT {
            return Err(format!("level {native_id} has an unsafe finishLine scale"));
        }
        for axis in 0..3 {
            finish_min[axis] = finish_min[axis].min(finish.origin[axis] - half_extent);
            finish_max[axis] = finish_max[axis].max(finish.origin[axis] + half_extent);
        }
    }
    Ok(CampaignGeometry {
        start,
        finish_min,
        finish_max,
    })
}

fn local_campaign(
    manifest_path: &Path,
    levels: &Path,
) -> Result<Vec<LocalCampaignRevision>, String> {
    if !levels.is_dir() {
        return Err(format!("levels directory is missing: {}", levels.display()));
    }
    let bytes = read_bounded(manifest_path, MAX_MANIFEST_BYTES, "campaign manifest")?;
    let manifest: CampaignManifest = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "cannot parse campaign manifest {}: {error}",
            manifest_path.display()
        )
    })?;
    if manifest.campaigns.len() != PINNED_CAMPAIGN_COUNT {
        return Err(format!(
            "campaign manifest contains {} levels; expected {PINNED_CAMPAIGN_COUNT}",
            manifest.campaigns.len()
        ));
    }
    let mut ids = BTreeSet::new();
    let mut coordinates = BTreeSet::new();
    let mut output = Vec::with_capacity(manifest.campaigns.len());
    for identity in manifest.campaigns {
        if !valid_native_id(&identity.native_id)
            || identity.display_name.is_empty()
            || identity.display_name.len() > 256
            || identity.display_name.chars().any(char::is_control)
        {
            return Err("campaign manifest has an unsafe identity".into());
        }
        if !ids.insert(identity.native_id.clone())
            || !coordinates.insert((identity.x_index, identity.y_index))
        {
            return Err("campaign manifest has duplicate campaign identities".into());
        }
        let path = levels.join(format!("{}.csv", identity.native_id));
        let level = read_bounded(&path, MAX_LEVEL_BYTES, "level")?;
        if level.is_empty() {
            return Err(format!("level {} is empty", path.display()));
        }
        let geometry = campaign_geometry(&level, &identity.native_id)?;
        let sha256 = format!("{:x}", Sha256::digest(&level));
        output.push(LocalCampaignRevision {
            id: identity.native_id.clone(),
            revision: sha256.clone(),
            build_identifier: identity.native_id,
            sha256,
            display_name: identity.display_name,
            download_url: String::new(),
            custom_content: false,
            max_bytes: level.len() as u64,
            start: geometry.start.origin,
            rotation: geometry.start.rotation,
            finish_min: geometry.finish_min,
            finish_max: geometry.finish_max,
            modes: ["retry", "one_life"],
            local_campaign: true,
        });
    }
    output.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(output)
}

fn usage() -> ! {
    eprintln!(
        "usage: catalog_inventory (campaign <widget-json> <levels-directory> [expected-count] | local-campaign <manifest-json> <installed-levels-directory>)"
    );
    std::process::exit(2)
}

fn main() {
    let mut args = env::args_os();
    let _ = args.next();
    let Some(command) = args.next() else { usage() };
    let Some(first) = args.next().map(PathBuf::from) else {
        usage();
    };
    let Some(levels) = args.next().map(PathBuf::from) else {
        usage();
    };
    let result = if command == "campaign" {
        let expected_count = match args.next() {
            None => PINNED_CAMPAIGN_COUNT,
            Some(value) => match value.to_string_lossy().parse::<usize>() {
                Ok(value) if value > 0 => value,
                _ => usage(),
            },
        };
        if args.next().is_some() {
            usage()
        }
        campaign(&first, &levels, expected_count).and_then(|records| {
            serde_json::to_string(&records)
                .map_err(|_| "cannot serialize campaign inventory".into())
        })
    } else if command == "local-campaign" {
        if args.next().is_some() {
            usage()
        }
        local_campaign(&first, &levels).and_then(|records| {
            serde_json::to_string(&records)
                .map_err(|_| "cannot serialize local campaign catalog".into())
        })
    } else {
        usage()
    };
    match result {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("catalog_inventory: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/bin/catalog_inventory.rs"]
mod tests;
