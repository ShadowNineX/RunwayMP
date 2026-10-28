//! Bounded, public CustomServer map inventory client.
//!
//! It only observes public map data. Returned records deliberately remain
//! candidates requiring an independent approval step before gameplay use.

use super::{
    custom_maps::{
        CustomMapError, MAX_LEVEL_RESPONSE_BYTES, MAX_LIST_ENTRIES, MAX_LIST_RESPONSE_BYTES,
        encode_level_list_request, encode_level_request, parse_level_list, parse_level_response,
    },
    http::IdleCap,
    platform::PlatformClient,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector, DefaultConnector};
use url::Url;

const MAX_PAGES: u32 = 512;
const MAX_MAPS: usize = MAX_PAGES as usize * MAX_LIST_ENTRIES;
/// Total response bytes accepted during one explicit inventory run.
///
/// This covers both paginated lists and individual map responses, so the
/// bounded per-request limits cannot add up to an unbounded crawl.
pub const DEFAULT_MAX_TOTAL_RESPONSE_BYTES: usize = 1024 * 1024 * 1024;
static CACHE_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct OnlineCandidate {
    pub source: String,
    pub source_identity: String,
    pub encoded_id: String,
    pub encoded_author: String,
    pub sha256: String,
    pub bytes: u64,
    pub approval_required: bool,
}

#[derive(Clone, Copy)]
struct Limits {
    connect: Duration,
    global: Duration,
    idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            global: Duration::from_secs(15),
            idle: Duration::from_secs(3),
        }
    }
}

pub struct CustomMapClient {
    base_url: String,
    limits: Limits,
    max_total_response_bytes: usize,
}

impl CustomMapClient {
    pub fn new(base_url: &str, allow_loopback_http: bool) -> Result<Self, String> {
        if !PlatformClient::valid_base_url(base_url, allow_loopback_http) {
            return Err("Custom map API requires HTTPS, except configured loopback HTTP.".into());
        }
        let parsed = Url::parse(base_url).map_err(|_| "Invalid custom map API URL.".to_owned())?;
        let base_url = parsed.as_str().trim_end_matches('/').to_owned();
        Ok(Self {
            base_url,
            limits: Limits::default(),
            max_total_response_bytes: DEFAULT_MAX_TOTAL_RESPONSE_BYTES,
        })
    }

    /// Overrides the aggregate response budget for this explicit inventory.
    pub fn with_max_total_response_bytes(mut self, bytes: usize) -> Result<Self, String> {
        if bytes == 0 {
            return Err("Custom map inventory response budget must be positive.".into());
        }
        self.max_total_response_bytes = bytes;
        Ok(self)
    }

    pub fn inventory(&self, cache_dir: Option<&Path>) -> Result<Vec<OnlineCandidate>, String> {
        let agent = self.agent();
        let mut page = 1;
        let mut seen = HashSet::new();
        let mut output = Vec::new();
        let mut remaining_response_bytes = self.max_total_response_bytes;
        loop {
            let form = encode_level_list_request(page).map_err(map_error)?;
            let response = self.post(
                &agent,
                "/requestLevelList",
                &form,
                MAX_LIST_RESPONSE_BYTES,
                &mut remaining_response_bytes,
            )?;
            let list = parse_level_list(&response).map_err(map_error)?;
            for listed in list.entries {
                if !seen.insert(listed.encoded_id.clone()) {
                    return Err("Custom map API repeated a level identifier across pages.".into());
                }
                if output.len() == MAX_MAPS {
                    return Err("Custom map API exceeded the inventory map limit.".into());
                }
                let form = encode_level_request(&listed.encoded_id).map_err(map_error)?;
                let response = self.post(
                    &agent,
                    "/requestLevel",
                    &form,
                    MAX_LEVEL_RESPONSE_BYTES,
                    &mut remaining_response_bytes,
                )?;
                let level = parse_level_response(&response).map_err(map_error)?;
                let bytes = level.level_data.len() as u64;
                let sha256 = format!("{:x}", Sha256::digest(&level.level_data));
                if let Some(cache_dir) = cache_dir {
                    cache_content(cache_dir, &sha256, &level.level_data)?;
                }
                output.push(OnlineCandidate {
                    source: "custom_server_public".into(),
                    source_identity: self.base_url.clone(),
                    encoded_id: listed.encoded_id,
                    encoded_author: listed.encoded_author,
                    sha256,
                    bytes,
                    approval_required: true,
                });
            }
            if !list.has_more_levels {
                return Ok(output);
            }
            if page == MAX_PAGES {
                return Err("Custom map API exceeded the page limit.".into());
            }
            page += 1;
        }
    }

    fn agent(&self) -> ureq::Agent {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(self.limits.connect))
            .timeout_global(Some(self.limits.global))
            .http_status_as_error(false)
            .max_redirects(0)
            .build();
        ureq::Agent::with_parts(
            config,
            DefaultConnector::default().chain(IdleCap {
                cap: self.limits.idle,
            }),
            DefaultResolver::default(),
        )
    }

    fn post(
        &self,
        agent: &ureq::Agent,
        endpoint: &str,
        form: &str,
        limit: usize,
        remaining_response_bytes: &mut usize,
    ) -> Result<Vec<u8>, String> {
        if *remaining_response_bytes == 0 {
            return Err("Custom map inventory exhausted its total response budget.".into());
        }
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("{}{endpoint}", self.base_url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "text/plain")
            .body(form.as_bytes())
            .map_err(|_| "Cannot build CustomServer request.".to_owned())?;
        let response = agent
            .run(request)
            .map_err(|_| "Custom map API could not be reached.".to_owned())?;
        if !(200..300).contains(&response.status().as_u16()) {
            return Err(format!(
                "Custom map API returned HTTP {} for {endpoint}.",
                response.status().as_u16()
            ));
        }
        let response = read_limited(
            response.into_body().into_reader(),
            limit.min(*remaining_response_bytes),
            endpoint,
        )?;
        *remaining_response_bytes -= response.len();
        Ok(response)
    }
}

fn read_limited(mut reader: impl Read, limit: usize, endpoint: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = reader.read(&mut buffer).map_err(|_| {
            format!("Custom map API response stalled or was interrupted at {endpoint}.")
        })?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len().saturating_add(count) > limit {
            return Err(format!(
                "Custom map API response exceeded its limit at {endpoint}."
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

fn cache_content(directory: &Path, sha256: &str, content: &[u8]) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "cannot create explicit cache directory {}: {error}",
            directory.display()
        )
    })?;
    let target = directory.join(sha256);
    if target.exists() {
        return verify_cache(&target, sha256, content.len() as u64);
    }
    let sequence = CACHE_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!(".{sha256}.{}.{}.tmp", std::process::id(), sequence));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| format!("cannot create cache file {}: {error}", temporary.display()))?;
    if let Err(error) = file.write_all(content).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&temporary);
        return Err(format!(
            "cannot write cache file {}: {error}",
            temporary.display()
        ));
    }
    drop(file);
    // A same-directory hard link publishes only if the destination does not
    // exist. Unlike rename, it cannot replace a concurrently-created file on
    // POSIX. The temporary link is ours and is removed in every outcome.
    match fs::hard_link(&temporary, &target) {
        Ok(()) => fs::remove_file(&temporary).map_err(|error| {
            format!(
                "cannot remove temporary cache file {}: {error}",
                temporary.display()
            )
        }),
        Err(_error) if target.exists() => {
            let _ = fs::remove_file(&temporary);
            verify_cache(&target, sha256, content.len() as u64)
        }
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(format!(
                "cannot publish cache file without replacing {}: {error}",
                target.display()
            ))
        }
    }
}

fn verify_cache(path: &Path, expected_hash: &str, expected_bytes: u64) -> Result<(), String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("cannot inspect cache file {}: {error}", path.display()))?;
    if metadata.len() != expected_bytes || metadata.len() > MAX_LEVEL_RESPONSE_BYTES as u64 {
        return Err(format!(
            "existing cache file {} does not match candidate size",
            path.display()
        ));
    }
    let mut file = File::open(path)
        .map_err(|error| format!("cannot read cache file {}: {error}", path.display()))?;
    let mut hash = Sha256::new();
    let mut read = 0_u64;
    let mut buffer = [0_u8; 8192];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read cache file {}: {error}", path.display()))?;
        if count == 0 {
            break;
        }
        read = read.saturating_add(count as u64);
        if read > expected_bytes || read > MAX_LEVEL_RESPONSE_BYTES as u64 {
            return Err(format!(
                "cache file {} changed while being read",
                path.display()
            ));
        }
        hash.update(&buffer[..count]);
    }
    if read != expected_bytes {
        return Err(format!(
            "cache file {} changed while being read",
            path.display()
        ));
    }
    if format!("{:x}", hash.finalize()) != expected_hash {
        return Err(format!(
            "existing cache file {} has a different hash",
            path.display()
        ));
    }
    Ok(())
}

fn map_error(error: CustomMapError) -> String {
    format!("Custom map API returned invalid data: {error:?}")
}

#[cfg(test)]
#[path = "../../tests/unit/services/custom_map_client.rs"]
mod tests;
