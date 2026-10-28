use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use super::http::IdleCap;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector, DefaultConnector};

pub const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const ABSOLUTE_MAX_BYTES: u64 = 128 * 1024 * 1024;
const CACHE_QUOTA_BYTES: u64 = 1024 * 1024 * 1024;
const CACHE_QUOTA_FILES: usize = 512;

#[derive(Clone, Debug)]
pub struct Manifest {
    pub download_url: String,
    pub sha256: String,
    pub max_bytes: u64,
    allow_loopback_http: bool,
}
impl Manifest {
    pub fn new(download_url: String, sha256: String, max_bytes: u64) -> Self {
        Self {
            download_url,
            sha256,
            max_bytes,
            allow_loopback_http: false,
        }
    }
    /// Explicit local-development permission; public HTTP remains rejected.
    pub fn with_loopback_http(mut self, allow: bool) -> Self {
        self.allow_loopback_http = allow;
        self
    }
}
#[derive(Clone, Debug, Default)]
pub struct Result {
    pub request_generation: u64,
    pub sha256: String,
    pub path: PathBuf,
    pub native_path: PathBuf,
    pub error: String,
}
enum Kind {
    Download,
    VerifyLocal,
}
struct Request {
    generation: u64,
    manifest: Manifest,
    local_path: PathBuf,
    native_directory: Option<PathBuf>,
    kind: Kind,
}
#[derive(Default)]
enum NativeProtection {
    #[default]
    Unknown,
    Known(String),
    ConfirmedNone,
}
#[derive(Default)]
struct State {
    pending: Option<Request>,
    results: VecDeque<Result>,
    native_protection: NativeProtection,
    stopping: bool,
}

/// Content verification and cache writes run on one worker.  The cache maps
/// only a trusted content hash to a filename and never derives a path from a
/// catalog map id or an untrusted URL.
pub struct ContentCache {
    root: Option<PathBuf>,
    generation: Arc<AtomicU64>,
    state: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl ContentCache {
    pub fn new(mod_root: PathBuf) -> Self {
        let root = mod_root
            .is_absolute()
            .then(|| mod_root.join("content-cache"));
        let generation = Arc::new(AtomicU64::new(0));
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let worker = {
            let root = root.clone();
            let generation = Arc::clone(&generation);
            let state = Arc::clone(&state);
            thread::spawn(move || worker_loop(root, generation, state))
        };
        Self {
            root,
            generation,
            state,
            worker: Some(worker),
        }
    }
    pub fn valid_sha256(value: &str) -> bool {
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
    pub fn valid_https_url(value: &str) -> bool {
        if value.len() > 2048 || value.contains(['\r', '\n', '\t', '#']) {
            return false;
        }
        let Ok(url) = Url::parse(value) else {
            return false;
        };
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    }
    fn valid_download_url(manifest: &Manifest) -> bool {
        if Self::valid_https_url(&manifest.download_url) {
            return true;
        }
        if !manifest.allow_loopback_http
            || manifest.download_url.len() > 2048
            || manifest.download_url.contains(['\r', '\n', '\t', '#'])
        {
            return false;
        }
        let Ok(url) = Url::parse(&manifest.download_url) else {
            return false;
        };
        url.scheme() == "http"
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none()
            && url.port() != Some(0)
            && match url.host() {
                Some(url::Host::Ipv4(address)) => address.is_loopback(),
                Some(url::Host::Ipv6(address)) => address.is_loopback(),
                _ => false,
            }
    }
    pub fn plain_json(data: &[u8]) -> bool {
        if data.is_empty() || data.len() as u64 > ABSOLUTE_MAX_BYTES {
            return false;
        }
        let Ok(text) = std::str::from_utf8(data) else {
            return false;
        };
        let text = text.trim();
        if !((text.starts_with('{') && text.ends_with('}'))
            || (text.starts_with('[') && text.ends_with(']')))
        {
            return false;
        }
        let mut depth = 0usize;
        let mut quoted = false;
        let mut escaped = false;
        for byte in data {
            if quoted {
                if escaped {
                    escaped = false;
                } else if *byte == b'\\' {
                    escaped = true;
                } else if *byte == b'"' {
                    quoted = false;
                }
                continue;
            }
            match *byte {
                b'"' => quoted = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > 512 {
                        return false;
                    }
                }
                b'}' | b']' => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        !quoted && depth == 0 && serde_json::from_str::<serde_json::Value>(text).is_ok()
    }
    pub fn valid_level_csv(data: &[u8]) -> bool {
        if data.is_empty() || data.len() as u64 > ABSOLUTE_MAX_BYTES {
            return false;
        }
        let Ok(text) = std::str::from_utf8(data) else {
            return false;
        };
        let (mut metadata, mut vectors, mut deleter, mut start, mut finish, mut placeable) =
            (false, false, false, false, false, false);
        for raw_line in text.lines() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            if line.len() > 64 * 1024 || line.as_bytes().contains(&0) {
                return false;
            }
            let columns: Vec<&str> = line
                .split(',')
                .map(|value| value.trim_matches([' ', '\t']))
                .collect();
            if columns.len() > 512 {
                return false;
            }
            let kind = columns.first().copied().unwrap_or_default();
            if kind.is_empty()
                || kind.len() > 96
                || !kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return false;
            }
            match kind {
                "metadata" => metadata = columns.len() >= 3,
                "VectorVariables" => vectors = columns.len() >= 5,
                "deleterPoints" => deleter = columns.len() >= 3,
                "startLine" => start = finite_transform(&columns),
                "finishLine" => finish = finite_transform(&columns),
                _ => {
                    if !finite_transform(&columns) {
                        return false;
                    }
                    placeable = true;
                }
            }
        }
        metadata && vectors && deleter && start && finish && placeable
    }
    pub fn sha256_hex(data: &[u8]) -> String {
        format!("{:x}", Sha256::digest(data))
    }
    pub fn hash_matches(data: &[u8], expected: &str) -> bool {
        Self::valid_sha256(expected) && Self::sha256_hex(data).eq_ignore_ascii_case(expected)
    }
    pub fn completion_is_current(request_generation: u64, current_generation: u64) -> bool {
        request_generation == current_generation
    }
    /// Records the active derived native level without touching the filesystem.
    /// Unknown and stock ids deliberately preserve the prior protection during travel.
    pub fn protect_native_level(&self, native_id: &str) {
        let Some(hash) = native_stage_hash(native_id) else {
            return;
        };
        let (lock, _) = &*self.state;
        lock.lock()
            .expect("content state poisoned")
            .native_protection = NativeProtection::Known(hash.to_owned());
    }
    /// Marks native identity unavailable (for loading/travel); pruning then
    /// fails closed until the game thread provides a confirmed identity.
    pub fn mark_native_identity_unknown(&self) {
        let (lock, _) = &*self.state;
        lock.lock()
            .expect("content state poisoned")
            .native_protection = NativeProtection::Unknown;
    }
    /// Allows native-stage pruning only after the game thread has authoritatively
    /// confirmed that no derived native level is active.
    pub fn confirm_no_native_level(&self) {
        let (lock, _) = &*self.state;
        lock.lock()
            .expect("content state poisoned")
            .native_protection = NativeProtection::ConfirmedNone;
    }
    pub fn download(
        &self,
        generation: u64,
        mut manifest: Manifest,
        native_directory: Option<PathBuf>,
    ) -> bool {
        self.set_generation(generation);
        let mut bad = Result {
            request_generation: generation,
            sha256: manifest.sha256.clone(),
            ..Result::default()
        };
        if self.root.is_none() {
            bad.error = "The content cache has no absolute mod directory.".into();
        } else if !Self::valid_download_url(&manifest) {
            bad.error =
                "Approved map downloads require HTTPS or explicitly enabled local development."
                    .into();
        } else if !Self::valid_sha256(&manifest.sha256) {
            bad.error = "Approved map content has an invalid SHA-256 hash.".into();
        } else if manifest.max_bytes == 0 || manifest.max_bytes > ABSOLUTE_MAX_BYTES {
            bad.error = "Approved map content exceeds the cache limit.".into();
        } else if native_directory
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            bad.error = "The native level directory must be absolute.".into();
        }
        if !bad.error.is_empty() {
            self.publish(bad);
            return false;
        }
        manifest.sha256.make_ascii_lowercase();
        self.enqueue(Request {
            generation,
            manifest,
            local_path: PathBuf::new(),
            native_directory,
            kind: Kind::Download,
        });
        true
    }
    pub fn verify_local(
        &self,
        generation: u64,
        local_path: PathBuf,
        mut manifest: Manifest,
    ) -> bool {
        self.set_generation(generation);
        let mut bad = Result {
            request_generation: generation,
            sha256: manifest.sha256.clone(),
            ..Result::default()
        };
        if !local_path.is_absolute() {
            bad.error = "The native level path must be absolute.".into();
        } else if !local_path
            .extension()
            .is_some_and(|value| value.eq_ignore_ascii_case("csv"))
        {
            bad.error = "The native level path must name a CSV file.".into();
        } else if !Self::valid_sha256(&manifest.sha256) {
            bad.error = "Approved map content has an invalid SHA-256 hash.".into();
        } else if manifest.max_bytes == 0 || manifest.max_bytes > ABSOLUTE_MAX_BYTES {
            bad.error = "Approved map content exceeds the cache limit.".into();
        }
        if !bad.error.is_empty() {
            self.publish(bad);
            return false;
        }
        manifest.sha256.make_ascii_lowercase();
        self.enqueue(Request {
            generation,
            manifest,
            local_path,
            native_directory: None,
            kind: Kind::VerifyLocal,
        });
        true
    }
    pub fn cancel(&self, next_generation: u64) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().expect("content state poisoned");
        self.generation.store(next_generation, Ordering::Release);
        state.pending = None;
        state.results.clear();
        wake.notify_all();
    }
    pub fn take_results(&self) -> Vec<Result> {
        let (lock, _) = &*self.state;
        lock.lock()
            .expect("content state poisoned")
            .results
            .drain(..)
            .collect()
    }
    fn enqueue(&self, request: Request) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().expect("content state poisoned");
        state.pending = Some(request);
        wake.notify_one();
    }
    fn set_generation(&self, generation: u64) {
        let (lock, _) = &*self.state;
        let _state = lock.lock().expect("content state poisoned");
        self.generation.store(generation, Ordering::Release);
    }
    fn publish(&self, result: Result) {
        if self.generation.load(Ordering::Acquire) != result.request_generation {
            return;
        }
        let (lock, _) = &*self.state;
        let mut state = lock.lock().expect("content state poisoned");
        if self.generation.load(Ordering::Acquire) == result.request_generation
            && state.results.len() < 8
        {
            state.results.push_back(result);
        }
    }
}
impl Drop for ContentCache {
    fn drop(&mut self) {
        self.cancel(u64::MAX);
        let (lock, wake) = &*self.state;
        lock.lock().expect("content state poisoned").stopping = true;
        wake.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn finite_transform(columns: &[&str]) -> bool {
    columns.len() >= 10
        && columns[1..10].iter().all(|value| {
            value.len() <= 96
                && !value.trim().is_empty()
                && value.trim().parse::<f32>().is_ok_and(f32::is_finite)
        })
}
#[cfg(windows)]
fn safe_regular(path: &Path, maximum: u64) -> Option<Vec<u8>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    // Open the reparse point itself and inspect that handle.  Checking a path
    // before opening it permits a junction/symlink swap to redirect reads.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.file_type().is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() == 0
        || metadata.len() > maximum
        || metadata.len() > ABSOLUTE_MAX_BYTES
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == metadata.len()).then_some(bytes)
}
#[cfg(windows)]
fn verified_deletion_handle(path: &Path, maximum: u64) -> Option<(Vec<u8>, File)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const DELETE: u32 = 0x0001_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    let file = OpenOptions::new()
        .read(true)
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.file_type().is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() == 0
        || metadata.len() > maximum
        || metadata.len() > ABSOLUTE_MAX_BYTES
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.try_clone()
        .ok()?
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == metadata.len()).then_some((bytes, file))
}
#[cfg(windows)]
fn delete_verified_handle(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            &disposition as *const FILE_DISPOSITION_INFO as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        ) != 0
    }
}
/// Retains the checked directory identity across path-based child operations.
/// Windows denies directory rename/replacement until this guard is dropped.
struct DirectoryGuard {
    #[cfg(windows)]
    _file: File,
}
impl DirectoryGuard {
    #[cfg(windows)]
    fn open(path: &Path) -> Option<Self> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        (metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
            .then_some(Self { _file: file })
    }
    #[cfg(not(windows))]
    fn open(path: &Path) -> Option<Self> {
        fs::symlink_metadata(path)
            .is_ok_and(|m| m.file_type().is_dir() && !m.file_type().is_symlink())
            .then_some(Self {})
    }
}
#[cfg(not(windows))]
fn safe_regular(path: &Path, maximum: u64) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() == 0
        || metadata.len() > maximum
        || metadata.len() > ABSOLUTE_MAX_BYTES
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .ok()?
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == metadata.len()).then_some(bytes)
}
fn owned_cache_name(name: &std::ffi::OsStr) -> bool {
    let Some(value) = name.to_str() else {
        return false;
    };
    value.len() == 68 && value.ends_with(".csv") && ContentCache::valid_sha256(&value[..64])
}
#[derive(Clone, Copy)]
struct Quota {
    bytes: u64,
    files: usize,
}
const CACHE_QUOTA: Quota = Quota {
    bytes: CACHE_QUOTA_BYTES,
    files: CACHE_QUOTA_FILES,
};
struct EvictionCandidate {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
    #[cfg(windows)]
    handle: File,
}
struct PruneContext<'a> {
    directory: &'a Path,
    destination: &'a Path,
    incoming: u64,
    requested_hash: &'a str,
    generation: &'a AtomicU64,
    request_generation: u64,
    quota: Quota,
    allow_eviction: bool,
    state: &'a Arc<(Mutex<State>, Condvar)>,
    native_identity_protection: bool,
    #[cfg(test)]
    before_mutation: &'a dyn Fn(),
}
fn native_stage_hash(value: &str) -> Option<&str> {
    let value = value.strip_suffix(".csv").unwrap_or(value);
    let hash = value.strip_prefix("runwaymp-")?;
    ContentCache::valid_sha256(hash).then_some(hash)
}
fn native_protected_hash(state: &Arc<(Mutex<State>, Condvar)>) -> Option<String> {
    let (lock, _) = &**state;
    native_protected_hash_locked(&lock.lock().expect("content state poisoned"))
        .map(|mut hashes| hashes.pop().unwrap_or_default())
}
fn native_protected_hash_locked(state: &State) -> Option<Vec<String>> {
    match &state.native_protection {
        NativeProtection::Unknown => None,
        NativeProtection::Known(hash) => Some(vec![hash.clone()]),
        NativeProtection::ConfirmedNone => Some(Vec::new()),
    }
}
fn protected_hashes(context: &PruneContext<'_>) -> Option<Vec<String>> {
    let (lock, _) = &**context.state;
    protected_hashes_locked(
        &lock.lock().expect("content state poisoned"),
        context.native_identity_protection,
    )
}
fn protected_hashes_locked(state: &State, native_identity_protection: bool) -> Option<Vec<String>> {
    if native_identity_protection {
        native_protected_hash_locked(state)
    } else {
        Some(Vec::new())
    }
}
fn quota_has_space(total: u64, files: usize, incoming: u64, quota: Quota) -> bool {
    incoming <= quota.bytes && files < quota.files && total <= quota.bytes.saturating_sub(incoming)
}
fn prune_for_space(
    context: PruneContext<'_>,
    hash_from_path: impl Fn(&Path) -> Option<&str>,
) -> bool {
    let Some(_directory_guard) = DirectoryGuard::open(context.directory) else {
        return false;
    };
    if context.generation.load(Ordering::Acquire) != context.request_generation {
        return false;
    }
    let mut total = 0u64;
    let mut files = 0usize;
    let mut candidates = Vec::new();
    let mut has_unowned_named_file = false;
    let Ok(entries) = fs::read_dir(context.directory) else {
        return false;
    };
    for entry in entries {
        if context.generation.load(Ordering::Acquire) != context.request_generation {
            return false;
        }
        let Ok(entry) = entry else {
            return false;
        };
        let path = entry.path();
        let Some(hash) = hash_from_path(&path) else {
            continue;
        };
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            return false;
        };
        if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
            return false;
        }
        total = match total.checked_add(metadata.len()) {
            Some(total) => total,
            None => return false,
        };
        files += 1;
        if path == context.destination
            || hash.eq_ignore_ascii_case(context.requested_hash)
            || protected_hashes(&context).is_some_and(|protected| {
                protected
                    .iter()
                    .any(|value| hash.eq_ignore_ascii_case(value))
            })
        {
            continue;
        }
        #[cfg(windows)]
        let Some((content, handle)) = verified_deletion_handle(&path, ABSOLUTE_MAX_BYTES) else {
            has_unowned_named_file = true;
            continue;
        };
        #[cfg(not(windows))]
        let Some(content) = safe_regular(&path, ABSOLUTE_MAX_BYTES) else {
            has_unowned_named_file = true;
            continue;
        };
        if ContentCache::valid_level_csv(&content) && ContentCache::hash_matches(&content, hash) {
            candidates.push(EvictionCandidate {
                path,
                bytes: metadata.len(),
                modified: metadata.modified().unwrap_or(UNIX_EPOCH),
                #[cfg(windows)]
                handle,
            });
        } else {
            has_unowned_named_file = true;
        }
    }
    if quota_has_space(total, files, context.incoming, context.quota) {
        return true;
    }
    if !context.allow_eviction {
        return false;
    }
    // A name-shaped file with altered or foreign contents consumes quota but
    // makes the directory mixed-ownership.  Do not reclaim other entries in
    // that state: capacity failure is safer than surprising a user who placed
    // their own maps beside the derived cache.
    if has_unowned_named_file {
        return false;
    }
    candidates.sort_by_key(|candidate| candidate.modified);
    for candidate in candidates {
        if context.generation.load(Ordering::Acquire) != context.request_generation {
            return false;
        }
        #[cfg(test)]
        (context.before_mutation)();
        let (lock, _) = &**context.state;
        let state = lock.lock().expect("content state poisoned");
        if context.generation.load(Ordering::Acquire) != context.request_generation {
            return false;
        }
        let Some(protected) = protected_hashes_locked(&state, context.native_identity_protection)
        else {
            return false;
        };
        let Some(hash) = hash_from_path(&candidate.path) else {
            return false;
        };
        if hash.eq_ignore_ascii_case(context.requested_hash)
            || protected
                .iter()
                .any(|value| hash.eq_ignore_ascii_case(value))
        {
            continue;
        }
        #[cfg(windows)]
        let removed = delete_verified_handle(&candidate.handle);
        #[cfg(not(windows))]
        let removed = false;
        if !removed {
            return false;
        }
        total = match total.checked_sub(candidate.bytes) {
            Some(total) => total,
            None => return false,
        };
        files = match files.checked_sub(1) {
            Some(files) => files,
            None => return false,
        };
        if quota_has_space(total, files, context.incoming, context.quota) {
            return true;
        }
    }
    false
}
fn cache_quota_allows_with_state(
    root: &Path,
    final_path: &Path,
    incoming: u64,
    generation: &AtomicU64,
    request_generation: u64,
    quota: Quota,
    state: &Arc<(Mutex<State>, Condvar)>,
) -> bool {
    let Some(requested_hash) = final_path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.len() == 68 && name.ends_with(".csv"))
        .map(|name| &name[..64])
    else {
        return false;
    };
    if final_path.exists() {
        return safe_regular(final_path, ABSOLUTE_MAX_BYTES).is_some_and(|content| {
            ContentCache::valid_level_csv(&content)
                && ContentCache::hash_matches(&content, requested_hash)
        });
    }
    prune_for_space(
        PruneContext {
            directory: root,
            destination: final_path,
            incoming,
            requested_hash,
            generation,
            request_generation,
            quota,
            allow_eviction: true,
            state,
            native_identity_protection: false,
            #[cfg(test)]
            before_mutation: &tests::no_mutation_hook,
        },
        |path| {
            path.file_name()
                .filter(|name| owned_cache_name(name))
                .and_then(|name| name.to_str())
                .map(|name| &name[..64])
        },
    )
}
fn stage_native(
    directory: &Path,
    hash: &str,
    content: &[u8],
    state: &Arc<(Mutex<State>, Condvar)>,
    generation: &AtomicU64,
    request_generation: u64,
    quota: Quota,
) -> Option<PathBuf> {
    let _directory_guard = DirectoryGuard::open(directory)?;
    let destination = directory.join(format!("runwaymp-{hash}.csv"));
    if destination.exists() {
        return safe_regular(&destination, content.len() as u64)
            .filter(|old| old.as_slice() == content)
            .map(|_| destination);
    }
    // Without a known active native identity, fail closed only when pruning is
    // needed: a new map may still use free quota safely.
    let protection = native_protected_hash(state);
    if prune_for_space(
        PruneContext {
            directory,
            destination: &destination,
            incoming: content.len() as u64,
            requested_hash: hash,
            generation,
            request_generation,
            quota,
            allow_eviction: protection.is_some(),
            state,
            native_identity_protection: true,
            #[cfg(test)]
            before_mutation: &tests::no_mutation_hook,
        },
        |path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(native_stage_hash)
        },
    ) && atomic_write_new_current(&destination, content, state, generation, request_generation)
    {
        Some(destination)
    } else {
        None
    }
}
fn write_new_temporary(destination: &Path, content: &[u8]) -> Option<PathBuf> {
    let parent = destination.parent()?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = parent.join(format!(".runwaymp-{nonce}.tmp"));
    let result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(content)?;
            file.sync_all()
        });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
        return None;
    }
    Some(temporary)
}
fn atomic_write_new_current(
    destination: &Path,
    content: &[u8],
    state: &Arc<(Mutex<State>, Condvar)>,
    generation: &AtomicU64,
    request_generation: u64,
) -> bool {
    let Some(_directory_guard) = destination.parent().and_then(DirectoryGuard::open) else {
        return false;
    };
    let Some(temporary) = write_new_temporary(destination, content) else {
        return false;
    };
    let (lock, _) = &**state;
    let _state = lock.lock().expect("content state poisoned");
    // `hard_link` is a no-clobber publish: an intervening user file makes the
    // install fail instead of replacing it.  The temporary's later removal
    // leaves the published content intact.
    let result = generation.load(Ordering::Acquire) == request_generation
        && fs::hard_link(&temporary, destination).is_ok()
        && fs::remove_file(&temporary).is_ok();
    if !result {
        let _ = fs::remove_file(&temporary);
    }
    result
}
fn worker_loop(
    root: Option<PathBuf>,
    generation: Arc<AtomicU64>,
    state: Arc<(Mutex<State>, Condvar)>,
) {
    loop {
        let request = {
            let (lock, wake) = &*state;
            let mut state = lock.lock().expect("content state poisoned");
            while state.pending.is_none() && !state.stopping {
                state = wake.wait(state).expect("content state poisoned");
            }
            if state.stopping {
                return;
            }
            state.pending.take().expect("request pending")
        };
        if generation.load(Ordering::Acquire) != request.generation {
            continue;
        }
        let result = match request.kind {
            Kind::Download => fetch(root.as_deref(), &generation, &state, &request),
            Kind::VerifyLocal => verify(&generation, &request),
        };
        if generation.load(Ordering::Acquire) == result.request_generation {
            let (lock, _) = &*state;
            let mut state = lock.lock().expect("content state poisoned");
            if generation.load(Ordering::Acquire) == result.request_generation
                && state.results.len() < 8
            {
                state.results.push_back(result);
            }
        }
    }
}
fn verify(generation: &AtomicU64, request: &Request) -> Result {
    let mut result = Result {
        request_generation: request.generation,
        sha256: request.manifest.sha256.clone(),
        ..Result::default()
    };
    let Some(bytes) = safe_regular(&request.local_path, request.manifest.max_bytes) else {
        result.error = "The installed campaign level could not be read safely.".into();
        return result;
    };
    if generation.load(Ordering::Acquire) != request.generation {
        return result;
    }
    if !ContentCache::valid_level_csv(&bytes) {
        result.error = "The installed campaign level is not a supported Neodash CSV map.".into();
    } else if !ContentCache::hash_matches(&bytes, &request.manifest.sha256) {
        result.error =
            "The installed campaign level did not match its approved SHA-256 hash.".into();
    } else {
        result.path = request.local_path.clone();
        result.native_path = request.local_path.clone();
    }
    result
}
fn fetch(
    root: Option<&Path>,
    generation: &AtomicU64,
    state: &Arc<(Mutex<State>, Condvar)>,
    request: &Request,
) -> Result {
    let mut result = Result {
        request_generation: request.generation,
        sha256: request.manifest.sha256.clone(),
        ..Result::default()
    };
    let Some(root) = root else {
        result.error = "The content cache has no absolute mod directory.".into();
        return result;
    };
    if fs::create_dir_all(root).is_err() {
        result.error = "Could not create the mod content cache.".into();
        return result;
    }
    let Some(_root_guard) = DirectoryGuard::open(root) else {
        result.error = "Could not safely open the mod content cache.".into();
        return result;
    };
    let final_path = root.join(format!("{}.csv", request.manifest.sha256));
    if let Some(bytes) = safe_regular(&final_path, request.manifest.max_bytes)
        && ContentCache::valid_level_csv(&bytes)
        && ContentCache::hash_matches(&bytes, &request.manifest.sha256)
    {
        result.path = final_path;
        if let Some(directory) = request.native_directory.as_deref() {
            if generation.load(Ordering::Acquire) != request.generation {
                return Result {
                    request_generation: request.generation,
                    sha256: request.manifest.sha256.clone(),
                    ..Result::default()
                };
            }
            if let Some(path) = stage_native(
                directory,
                &request.manifest.sha256,
                &bytes,
                state,
                generation,
                request.generation,
                CACHE_QUOTA,
            ) {
                result.native_path = path;
            } else {
                result.error =
                    "Could not safely stage the verified map for the native level loader.".into();
            }
        }
        return result;
    }
    if !cache_quota_allows_with_state(
        root,
        &final_path,
        request.manifest.max_bytes,
        generation,
        request.generation,
        CACHE_QUOTA,
        state,
    ) {
        result.error = "The mod content cache has no safely reclaimable space.".into();
        return result;
    }
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(3)))
        // ureq 3 exposes a connect timeout and one total timeout here.  Keep
        // the native 90-second bounded download budget rather than applying
        // the old per-I/O 4s value to the complete map transfer.
        .timeout_global(Some(Duration::from_secs(90)))
        .max_redirects(0)
        .build();
    let agent = ureq::Agent::with_parts(
        config,
        DefaultConnector::default().chain(IdleCap {
            cap: Duration::from_secs(4),
        }),
        DefaultResolver::default(),
    );
    let response = match agent
        .get(&request.manifest.download_url)
        .header("Accept", "text/csv")
        .call()
    {
        Ok(response) if response.status().as_u16() == 200 => response,
        _ => {
            result.error = "The approved map download was rejected.".into();
            return result;
        }
    };
    if response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|value| value > request.manifest.max_bytes)
    {
        result.error = "The approved map download was rejected.".into();
        return result;
    }
    let mut reader = response.into_body().into_reader();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        if generation.load(Ordering::Acquire) != request.generation {
            return result;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) if bytes.len() as u64 + read as u64 <= request.manifest.max_bytes => {
                bytes.extend_from_slice(&buffer[..read])
            }
            _ => {
                result.error = "The approved map download exceeded its limit.".into();
                return result;
            }
        }
    }
    if !ContentCache::valid_level_csv(&bytes)
        || !ContentCache::hash_matches(&bytes, &request.manifest.sha256)
    {
        result.error = "Approved map content did not match its SHA-256 hash.".into();
        return result;
    }
    if !atomic_write_new_current(&final_path, &bytes, state, generation, request.generation) {
        result.error =
            "Could not install verified map content without replacing an existing file.".into();
        return result;
    }
    result.path = final_path;
    if let Some(directory) = request.native_directory.as_deref() {
        if generation.load(Ordering::Acquire) != request.generation {
            return Result {
                request_generation: request.generation,
                sha256: request.manifest.sha256.clone(),
                ..Result::default()
            };
        }
        if let Some(path) = stage_native(
            directory,
            &request.manifest.sha256,
            &bytes,
            state,
            generation,
            request.generation,
            CACHE_QUOTA,
        ) {
            result.native_path = path;
        } else {
            result.error =
                "Could not safely stage the verified map for the native level loader.".into();
        }
    }
    result
}

#[cfg(test)]
#[path = "../../tests/unit/services/content.rs"]
mod tests;
