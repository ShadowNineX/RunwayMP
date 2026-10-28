//! Strict, offline construction of the operator-approved map catalog.
//!
//! Inventories are observations, not authority.  This module only produces a
//! catalog when every observed candidate has one matching, explicit approval.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

pub const MAX_MAP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CATALOG_BYTES: usize = 16 << 20;
const MAX_CATALOG_ENTRIES: usize = 8192;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CampaignCandidate {
    pub real_id: String,
    pub native_id: String,
    pub display_name: String,
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub approval_required: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OnlineCandidate {
    pub source: String,
    pub source_identity: String,
    pub encoded_id: String,
    pub encoded_author: String,
    pub sha256: String,
    pub bytes: u64,
    pub approval_required: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ApprovalMetadata {
    pub approvals: Vec<Approval>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub id: String,
    pub sha256: String,
    pub display_name: Option<String>,
    pub approved: bool,
    pub build_identifier: Option<String>,
    pub start: Option<[f64; 3]>,
    pub rotation: Option<[f32; 3]>,
    pub finish_min: Option<[f64; 3]>,
    pub finish_max: Option<[f64; 3]>,
    pub modes: Vec<String>,
    pub evidence: String,
}

/// The exact shape accepted by Go's `platform.MapRevision` decoder.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MapRevision {
    pub id: String,
    pub revision: String,
    pub build_identifier: String,
    pub sha256: String,
    pub display_name: String,
    pub download_url: String,
    pub custom_content: bool,
    pub max_bytes: i64,
    pub start: [f64; 3],
    pub rotation: [f32; 3],
    pub finish_min: [f64; 3],
    pub finish_max: [f64; 3],
    pub modes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    id: String,
    sha256: String,
    bytes: u64,
    display_name: Option<String>,
    custom_content: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildOptions<'a> {
    pub content_base_url: Option<&'a str>,
    pub allow_loopback_http: bool,
}

pub fn build_catalog(
    campaign: &[CampaignCandidate],
    online: &[OnlineCandidate],
    metadata: &ApprovalMetadata,
    options: BuildOptions<'_>,
) -> Result<Vec<MapRevision>, String> {
    let candidates = candidates(campaign, online)?;
    if candidates.is_empty() {
        return Err("catalog has no candidates".into());
    }
    let base_url = match online.is_empty() {
        true => None,
        false => Some(valid_content_base_url(
            options
                .content_base_url
                .ok_or("--content-base-url is required for online content")?,
            options.allow_loopback_http,
        )?),
    };
    let approvals = approval_index(&metadata.approvals)?;
    if approvals.len() != candidates.len() {
        return Err("approval metadata must contain exactly one record for every candidate".into());
    }
    let mut output = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let approval = approvals
            .get(&(candidate.id.clone(), candidate.sha256.clone()))
            .ok_or_else(|| {
                format!(
                    "candidate {}@{} has no matching approval",
                    candidate.id, candidate.sha256
                )
            })?;
        output.push(join(candidate, approval, base_url.as_deref())?);
    }
    output.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.revision.cmp(&b.revision)));
    if serde_json::to_vec(&output)
        .map_err(|_| "cannot serialize catalog")?
        .len()
        > MAX_CATALOG_BYTES
    {
        return Err("catalog exceeds the master's 16 MiB input limit".into());
    }
    Ok(output)
}

/// Emits a non-publishable review skeleton; it never approves a candidate.
/// Operators must add evidence, coordinates, modes, and `approved: true`.
pub fn metadata_template(
    campaign: &[CampaignCandidate],
    online: &[OnlineCandidate],
) -> Result<ApprovalMetadata, String> {
    let mut approvals = Vec::new();
    for candidate in candidates(campaign, online)? {
        approvals.push(Approval {
            id: candidate.id,
            sha256: candidate.sha256,
            display_name: candidate.display_name,
            approved: false,
            build_identifier: None,
            start: None,
            rotation: None,
            finish_min: None,
            finish_max: None,
            modes: Vec::new(),
            evidence: String::new(),
        });
    }
    Ok(ApprovalMetadata { approvals })
}

fn candidates(
    campaign: &[CampaignCandidate],
    online: &[OnlineCandidate],
) -> Result<Vec<Candidate>, String> {
    let mut values = Vec::with_capacity(campaign.len() + online.len());
    for value in campaign {
        if !value.approval_required
            || !valid_id(&value.native_id)
            || !valid_sha256(&value.sha256)
            || value.bytes == 0
            || value.bytes > MAX_MAP_BYTES
            || !valid_display_name(&value.display_name)
        {
            return Err(format!("invalid campaign candidate {:?}", value.native_id));
        }
        values.push(Candidate {
            id: value.native_id.clone(),
            sha256: value.sha256.clone(),
            bytes: value.bytes,
            display_name: Some(value.display_name.clone()),
            custom_content: false,
        });
    }
    for value in online {
        if !value.approval_required
            || value.source != "custom_server_public"
            || value.source_identity.is_empty()
            || !valid_sha256(&value.sha256)
            || value.bytes == 0
            || value.bytes > MAX_MAP_BYTES
            || !valid_base64_token(&value.encoded_id)
        {
            return Err(format!("invalid online candidate {:?}", value.encoded_id));
        }
        values.push(Candidate {
            id: online_id(&value.source_identity, &value.encoded_id),
            sha256: value.sha256.clone(),
            bytes: value.bytes,
            display_name: decode_readable_name(&value.encoded_id),
            custom_content: true,
        });
    }
    let mut seen_ids = BTreeSet::new();
    for candidate in &values {
        if !seen_ids.insert(candidate.id.clone()) {
            return Err(format!(
                "ambiguous duplicate candidate identity {}",
                candidate.id
            ));
        }
    }
    if values.len() > MAX_CATALOG_ENTRIES {
        return Err("catalog exceeds the master's 8192 entry limit".into());
    }
    Ok(values)
}

fn approval_index(approvals: &[Approval]) -> Result<BTreeMap<(String, String), &Approval>, String> {
    let mut index = BTreeMap::new();
    for approval in approvals {
        if !valid_id(&approval.id) || !valid_sha256(&approval.sha256) {
            return Err("approval has an invalid id or sha256".into());
        }
        let key = (approval.id.clone(), approval.sha256.clone());
        if index.insert(key.clone(), approval).is_some() {
            return Err(format!("ambiguous duplicate approval {}@{}", key.0, key.1));
        }
    }
    Ok(index)
}

fn join(
    candidate: Candidate,
    approval: &Approval,
    base_url: Option<&str>,
) -> Result<MapRevision, String> {
    if !approval.approved {
        return Err(format!(
            "candidate {} is not explicitly approved",
            candidate.id
        ));
    }
    if approval.evidence.trim().is_empty() {
        return Err(format!(
            "candidate {} approval has no evidence",
            candidate.id
        ));
    }
    let display_name = match (&candidate.display_name, &approval.display_name) {
        (Some(observed), Some(approved))
            if observed == approved && valid_display_name(approved) =>
        {
            approved.clone()
        }
        (Some(_), Some(_)) => {
            return Err(format!(
                "candidate {} approval changes its observed display name",
                candidate.id
            ));
        }
        (Some(observed), None) => observed.clone(),
        (None, Some(approved)) if valid_display_name(approved) => approved.clone(),
        (None, None) => String::new(),
        (None, Some(_)) => {
            return Err(format!(
                "candidate {} has an invalid display_name approval",
                candidate.id
            ));
        }
    };
    let display_name = if display_name.is_empty() {
        candidate.id.clone()
    } else {
        display_name
    };
    let start = approval
        .start
        .ok_or_else(|| format!("candidate {} approval has no start", candidate.id))?;
    let rotation = approval
        .rotation
        .ok_or_else(|| format!("candidate {} approval has no rotation", candidate.id))?;
    let finish_min = approval
        .finish_min
        .ok_or_else(|| format!("candidate {} approval has no finish_min", candidate.id))?;
    let finish_max = approval
        .finish_max
        .ok_or_else(|| format!("candidate {} approval has no finish_max", candidate.id))?;
    validate_geometry(&start, &rotation, &finish_min, &finish_max)?;
    if approval.modes.is_empty()
        || approval
            .modes
            .iter()
            .any(|mode| mode != "retry" && mode != "one_life")
    {
        return Err(format!(
            "candidate {} approval has invalid modes",
            candidate.id
        ));
    }
    let mut modes = approval.modes.clone();
    modes.sort();
    modes.dedup();
    let build_identifier = approval.build_identifier.clone().unwrap_or_default();
    if !build_identifier.is_empty() && !valid_build_identifier(&build_identifier) {
        return Err(format!(
            "candidate {} has invalid build_identifier",
            candidate.id
        ));
    }
    let download_url = if candidate.custom_content {
        let url = format!(
            "{}/v1/content/{}",
            base_url.ok_or("online content base URL missing")?,
            candidate.sha256
        );
        if url.len() > 2048 {
            return Err(format!(
                "candidate {} download URL exceeds Go's limit",
                candidate.id
            ));
        }
        url
    } else {
        String::new()
    };
    Ok(MapRevision {
        id: candidate.id,
        revision: candidate.sha256.clone(),
        build_identifier,
        sha256: candidate.sha256,
        display_name,
        download_url,
        custom_content: candidate.custom_content,
        max_bytes: i64::try_from(candidate.bytes).map_err(|_| "map size exceeds i64")?,
        start,
        rotation,
        finish_min,
        finish_max,
        modes,
    })
}

fn online_id(source_identity: &str, encoded_id: &str) -> String {
    let digest =
        Sha256::digest([source_identity.as_bytes(), b"\0", encoded_id.as_bytes()].concat());
    format!("online-{}", hex_lower(&digest)[..48].to_owned())
}

fn valid_content_base_url(value: &str, allow_loopback_http: bool) -> Result<String, String> {
    let url = url::Url::parse(value).map_err(|_| "content base URL is invalid")?;
    let is_loopback_http = url.scheme() == "http"
        && allow_loopback_http
        && url
            .host_str()
            .and_then(|host| host.parse::<IpAddr>().ok())
            .is_some_and(is_loopback_ip);
    if !(url.scheme() == "https" || is_loopback_http)
        || url.host_str().is_none()
        || url.username() != ""
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(
            "content base URL must be a root HTTPS origin, or explicit loopback HTTP for local development"
                .into(),
        );
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}
fn valid_build_identifier(value: &str) -> bool {
    value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'/'))
}
fn is_loopback_ip(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(ip) => ip.octets()[0] == 127,
        IpAddr::V6(ip) => ip.is_loopback(),
    }
}
fn valid_display_name(value: &str) -> bool {
    value.len() <= 256 && !value.chars().any(char::is_control)
}
fn valid_base64_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
}
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_readable_name(encoded: &str) -> Option<String> {
    let data = decode_base64(encoded)?;
    let decoded = String::from_utf8(data).ok()?;
    valid_display_name(&decoded).then_some(decoded)
}

fn decode_base64(value: &str) -> Option<Vec<u8>> {
    let clean = value.trim_end_matches('=');
    if clean.len() % 4 == 1 {
        return None;
    }
    let mut output = Vec::with_capacity(clean.len() * 3 / 4);
    let mut bits = 0u32;
    let mut count = 0u8;
    for byte in clean.bytes() {
        let six = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(six);
        count += 6;
        while count >= 8 {
            count -= 8;
            output.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(output)
}

fn validate_geometry(
    start: &[f64; 3],
    rotation: &[f32; 3],
    finish_min: &[f64; 3],
    finish_max: &[f64; 3],
) -> Result<(), String> {
    for axis in 0..3 {
        if !start[axis].is_finite()
            || !finish_min[axis].is_finite()
            || !finish_max[axis].is_finite()
            || start[axis].abs() > 10_000_000.0
            || finish_min[axis].abs() > 10_000_000.0
            || finish_max[axis].abs() > 10_000_000.0
            || finish_min[axis] > finish_max[axis]
            || !rotation[axis].is_finite()
            || rotation[axis].abs() > 36_000.0
        {
            return Err("approval has invalid coordinates".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/services/catalog.rs"]
mod tests;
