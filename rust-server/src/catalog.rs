//! Immutable map catalogue and content publication for the operator service.
//!
//! This module is intentionally independent of HTTP routing.  The platform
//! uses `Catalog` for room settings, while an HTTP layer maps `ContentResponse`
//! to its response writer.  Keeping bytes frozen at startup means a later file
//! replacement cannot alter an approved revision.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt, fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use url::Url;

pub const MAX_CATALOG_ENTRIES: usize = 8192;
pub const CATALOG_PAGE_LIMIT: usize = 128;
pub const MAX_APPROVED_CONTENT_BYTES: u64 = 128 << 20;

pub use crate::platform::MapRevision;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CatalogEntry {
    pub id: String,
    pub revision: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CatalogPage {
    pub maps: Vec<CatalogEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub total: usize,
    pub snapshot: String,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    revisions: BTreeMap<(String, String), MapRevision>,
    entries: Vec<CatalogEntry>,
    snapshot: String,
    allow_loopback_content: bool,
}

impl Catalog {
    pub fn new(
        revisions: Vec<MapRevision>,
        allow_loopback_content: bool,
    ) -> Result<Self, CatalogError> {
        if revisions.is_empty() {
            return Err(CatalogError::Invalid("catalog is empty"));
        }
        if revisions.len() > MAX_CATALOG_ENTRIES {
            return Err(CatalogError::Invalid(
                "catalog exceeds supported revision limit",
            ));
        }
        let mut map = BTreeMap::new();
        for revision in revisions {
            validate_map(&revision, allow_loopback_content)?;
            let key = (revision.id.clone(), revision.revision.clone());
            if map.insert(key, revision).is_some() {
                return Err(CatalogError::Invalid("duplicate map revision"));
            }
        }
        let entries = map
            .values()
            .map(|m| CatalogEntry {
                id: m.id.clone(),
                revision: m.revision.clone(),
                display_name: m.display_name.clone(),
            })
            .collect::<Vec<_>>();
        let canonical = serde_json::to_vec(&entries).map_err(CatalogError::Serialization)?;
        let snapshot = hex_sha256(&canonical);
        Ok(Self {
            revisions: map,
            entries,
            snapshot,
            allow_loopback_content,
        })
    }

    pub fn page(&self, offset: usize, limit: usize) -> Result<CatalogPage, CatalogError> {
        if limit == 0 || limit > CATALOG_PAGE_LIMIT {
            return Err(CatalogError::Invalid("limit must be between 1 and 128"));
        }
        if offset > self.entries.len() {
            return Err(CatalogError::Invalid("offset exceeds catalog"));
        }
        let end = offset.saturating_add(limit).min(self.entries.len());
        Ok(CatalogPage {
            maps: self.entries[offset..end].to_vec(),
            next_offset: (end < self.entries.len()).then_some(end),
            total: self.entries.len(),
            snapshot: self.snapshot.clone(),
        })
    }

    pub fn map_for(&self, id: &str, revision: &str, mode: &str) -> Option<&MapRevision> {
        let map = self.revisions.get(&(id.into(), revision.into()))?;
        map.modes
            .iter()
            .any(|candidate| candidate == mode)
            .then_some(map)
    }

    pub fn revisions(&self) -> impl Iterator<Item = &MapRevision> {
        self.revisions.values()
    }
    pub fn snapshot(&self) -> &str {
        &self.snapshot
    }
    pub fn allows_loopback_content(&self) -> bool {
        self.allow_loopback_content
    }
}

#[derive(Debug)]
pub enum CatalogError {
    Invalid(&'static str),
    Io(std::io::Error),
    Serialization(serde_json::Error),
}
impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::Io(error) => write!(f, "I/O: {error}"),
            Self::Serialization(error) => write!(f, "serialization: {error}"),
        }
    }
}
impl std::error::Error for CatalogError {}
impl From<std::io::Error> for CatalogError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub fn parse_page_query(query: &str) -> Result<(usize, usize), CatalogError> {
    let pairs =
        url::form_urlencoded::parse(query.trim_start_matches('?').as_bytes()).collect::<Vec<_>>();
    let mut offset = None;
    let mut limit = None;
    for (key, value) in pairs {
        let target = match key.as_ref() {
            "offset" => &mut offset,
            "limit" => &mut limit,
            _ => continue,
        };
        if target.is_some() {
            return Err(CatalogError::Invalid("duplicate pagination parameter"));
        }
        let number = value
            .parse::<usize>()
            .map_err(|_| CatalogError::Invalid("invalid pagination parameter"))?;
        *target = Some(number);
    }
    let offset = offset.unwrap_or(0);
    if offset > MAX_CATALOG_ENTRIES {
        return Err(CatalogError::Invalid("invalid offset"));
    }
    let limit = limit.unwrap_or(CATALOG_PAGE_LIMIT);
    if !(1..=CATALOG_PAGE_LIMIT).contains(&limit) {
        return Err(CatalogError::Invalid("limit must be between 1 and 128"));
    }
    Ok((offset, limit))
}

#[derive(Clone, Debug)]
pub struct ApprovedContent {
    content: BTreeMap<String, Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentResponse {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Arc<[u8]>>,
}

impl ApprovedContent {
    pub fn load(
        content_directory: impl AsRef<Path>,
        catalog: &Catalog,
        budget_bytes: u64,
    ) -> Result<Self, CatalogError> {
        if budget_bytes == 0 {
            return Err(CatalogError::Invalid("content budget must be positive"));
        }
        let directory = absolute_non_symlink_directory(content_directory.as_ref())?;
        let mut limits = BTreeMap::<String, u64>::new();
        for map in catalog.revisions() {
            if !map.custom_content {
                continue;
            }
            if !is_lower_sha256(&map.sha256)
                || map.max_bytes == 0
                || map.max_bytes > MAX_APPROVED_CONTENT_BYTES
            {
                return Err(CatalogError::Invalid(
                    "invalid approved custom-content revision",
                ));
            }
            limits
                .entry(map.sha256.clone())
                .and_modify(|existing| *existing = (*existing).min(map.max_bytes))
                .or_insert(map.max_bytes);
        }
        let mut remaining = budget_bytes;
        let mut content = BTreeMap::new();
        for (hash, limit) in limits {
            let bytes = read_approved_file(&directory, &hash, limit, remaining)?;
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .ok_or(CatalogError::Invalid("content budget exhausted"))?;
            content.insert(hash, Arc::from(bytes));
        }
        Ok(Self { content })
    }

    pub fn respond(&self, method: &str, path: &str) -> ContentResponse {
        if method != "GET" && method != "HEAD" {
            return ContentResponse {
                status: 405,
                headers: vec![("Allow", "GET, HEAD".into())],
                body: None,
            };
        }
        let Some(hash) = path
            .strip_prefix("/v1/content/")
            .filter(|value| !value.contains('/'))
        else {
            return ContentResponse {
                status: 404,
                headers: Vec::new(),
                body: None,
            };
        };
        let Some(bytes) = is_lower_sha256(hash)
            .then(|| self.content.get(hash))
            .flatten()
        else {
            return ContentResponse {
                status: 404,
                headers: Vec::new(),
                body: None,
            };
        };
        ContentResponse {
            status: 200,
            headers: vec![
                ("Content-Type", "text/csv; charset=utf-8".into()),
                ("Content-Length", bytes.len().to_string()),
                ("ETag", format!("\"{hash}\"")),
                (
                    "Cache-Control",
                    "public, max-age=31536000, immutable".into(),
                ),
                ("X-Content-Type-Options", "nosniff".into()),
            ],
            body: (method == "GET").then(|| Arc::clone(bytes)),
        }
    }
}

fn validate_map(map: &MapRevision, allow_loopback_content: bool) -> Result<(), CatalogError> {
    if !valid_catalog_id(&map.id)
        || map.revision.is_empty()
        || map.revision.len() > 128
        || (!map.build_identifier.is_empty()
            && (map.build_identifier.len() > 128 || !valid_wire_id(&map.build_identifier)))
        || map.display_name.len() > 256
        || map.display_name.chars().any(char::is_control)
        || map.modes.is_empty()
        || map
            .start
            .iter()
            .chain(map.finish_min.iter())
            .chain(map.finish_max.iter())
            .any(|v| !v.is_finite() || v.abs() > 10_000_000.0)
        || map
            .rotation
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 36_000.0)
        || map
            .finish_min
            .iter()
            .zip(map.finish_max.iter())
            .any(|(low, high)| low > high)
        || map
            .modes
            .iter()
            .any(|mode| mode != "retry" && mode != "one_life")
        || map.custom_content != !map.download_url.is_empty()
        || (map.local_campaign && (!allow_loopback_content || map.custom_content))
    {
        return Err(CatalogError::Invalid("invalid immutable map revision"));
    }
    if !map.sha256.is_empty() && !is_sha256(&map.sha256) {
        return Err(CatalogError::Invalid("invalid immutable map revision"));
    }
    if map.custom_content {
        if map.download_url.len() > 2048
            || map.download_url.contains(['\r', '\n', '\t', '#'])
            || map.sha256.is_empty()
            || map.max_bytes == 0
            || map.max_bytes > MAX_APPROVED_CONTENT_BYTES
        {
            return Err(CatalogError::Invalid("invalid immutable map revision"));
        }
        let url = Url::parse(&map.download_url)
            .map_err(|_| CatalogError::Invalid("invalid immutable map revision"))?;
        let local = url
            .host_str()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback());
        if url.username() != ""
            || url.password().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none()
            || !(url.scheme() == "https"
                || (allow_loopback_content
                    && url.scheme() == "http"
                    && url.query().is_none()
                    && local))
        {
            return Err(CatalogError::Invalid("invalid immutable map revision"));
        }
    }
    Ok(())
}

fn valid_catalog_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn valid_wire_id(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/' | b'.'))
}
fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn is_lower_sha256(value: &str) -> bool {
    is_sha256(value) && value.bytes().all(|b| !b.is_ascii_uppercase())
}
fn hex_sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn absolute_non_symlink_directory(path: &Path) -> Result<PathBuf, CatalogError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let metadata = fs::symlink_metadata(&absolute)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(CatalogError::Invalid(
            "content directory must be a non-symlink directory",
        ));
    }
    Ok(absolute)
}

fn read_approved_file(
    directory: &Path,
    hash: &str,
    limit: u64,
    remaining: u64,
) -> Result<Vec<u8>, CatalogError> {
    let path = directory.join(hash);
    let before = fs::symlink_metadata(&path)?;
    if !before.is_file()
        || before.file_type().is_symlink()
        || before.len() > limit
        || before.len() > remaining
    {
        return Err(CatalogError::Invalid(
            "approved content is not a bounded regular file",
        ));
    }
    let mut file = fs::File::open(&path)?;
    let mut bytes = Vec::with_capacity(before.len() as usize);
    file.by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if after.len() != before.len()
        || bytes.len() as u64 != before.len()
        || hex_sha256(&bytes) != hash
    {
        return Err(CatalogError::Invalid(
            "approved content changed or hash does not match",
        ));
    }
    Ok(bytes)
}
