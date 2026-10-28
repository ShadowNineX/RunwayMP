//! Opt-in, passive native-map observation journal.
//!
//! This deliberately gathers evidence only.  A component's render bounds are
//! not collision evidence and records produced here can never approve a map.
use crate::unreal::{Arg, find, find_first};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CONFIG_LIMIT: u64 = 8 * 1024;
const QUEUE_LIMIT: usize = 8;
const DEDUPE_LIMIT: usize = 8192;
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize)]
struct Observation {
    native_id: String,
    start: [f64; 3],
    rotation: [f64; 3],
    observed_finish_min: [f64; 3],
    observed_finish_max: [f64; 3],
    world_origin: [i32; 3],
    finish_actor_name: String,
    finish_component_name: String,
    timestamp_unix_seconds: u64,
    provenance: &'static str,
    approval_required: bool,
    approved: bool,
    finish_bounds_kind: &'static str,
    csv_sha256: Option<String>,
    csv_bytes: Option<u64>,
}

#[derive(Clone)]
struct Sample {
    observation: Observation,
    csv_path: Option<PathBuf>,
    // Opaque identity used only while comparing consecutive game-thread
    // samples. It is deliberately not public journal data.
    world_identity: u64,
}

pub struct NativeMapObserver {
    root: PathBuf,
    tx: Option<SyncSender<Sample>>,
    worker: Option<JoinHandle<()>>,
    previous: Option<Sample>,
    last_sample: Option<Instant>,
}

impl NativeMapObserver {
    pub fn new(mod_root: PathBuf) -> Self {
        if !capture_enabled(&mod_root) || !mod_root.is_absolute() {
            return Self::disabled(mod_root);
        }
        let (tx, rx) = mpsc::sync_channel(QUEUE_LIMIT);
        let root = mod_root.join("observations");
        let worker = thread::spawn(move || journal_worker(root, rx));
        Self {
            root: mod_root,
            tx: Some(tx),
            worker: Some(worker),
            previous: None,
            last_sample: None,
        }
    }

    fn disabled(root: PathBuf) -> Self {
        Self {
            root,
            tx: None,
            worker: None,
            previous: None,
            last_sample: None,
        }
    }

    /// Called only from the healthy game-thread update path.  All UObject and
    /// CallFrame-backed values are copied before the background worker sees it.
    pub fn update(&mut self) {
        if self.tx.is_none()
            || self
                .last_sample
                .is_some_and(|at| at.elapsed() < SAMPLE_INTERVAL)
        {
            return;
        }
        self.last_sample = Some(Instant::now());
        let Some(sample) = collect_sample(&self.root) else {
            self.previous = None;
            return;
        };
        if !ready_to_journal(self.previous.as_ref(), &sample) {
            self.previous = Some(sample);
            return;
        }
        if let Some(tx) = &self.tx {
            match tx.try_send(sample) {
                Ok(()) => self.previous = None,
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => self.tx = None,
            }
        }
    }

    pub fn shutdown(&mut self) {
        self.tx = None;
        if let Some(worker) = self.worker.take() {
            // File I/O is bounded below; never let shutdown wait forever after
            // a native fault. Dropping an unfinished handle detaches it.
            let deadline = Instant::now() + Duration::from_secs(1);
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

fn ready_to_journal(previous: Option<&Sample>, current: &Sample) -> bool {
    previous.is_some_and(|previous| {
        previous.world_identity == current.world_identity
            && same_observation(&previous.observation, &current.observation)
    })
}

fn same_observation(left: &Observation, right: &Observation) -> bool {
    left.native_id == right.native_id
        && left.start == right.start
        && left.rotation == right.rotation
        && left.observed_finish_min == right.observed_finish_min
        && left.observed_finish_max == right.observed_finish_max
        && left.world_origin == right.world_origin
        && left.finish_actor_name == right.finish_actor_name
        && left.finish_component_name == right.finish_component_name
        && left.provenance == right.provenance
        && left.approval_required == right.approval_required
        && left.approved == right.approved
        && left.finish_bounds_kind == right.finish_bounds_kind
}

impl Drop for NativeMapObserver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn capture_enabled(mod_root: &Path) -> bool {
    let Ok(mut file) = File::open(mod_root.join("client.json")) else {
        return false;
    };
    let mut bytes = Vec::new();
    if Read::by_ref(&mut file)
        .take(CONFIG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > CONFIG_LIMIT
    {
        return false;
    }
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|json| {
            json.get("capture_map_metadata")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false)
}

fn finite(v: [f32; 3]) -> Option<[f64; 3]> {
    v.iter().all(|x| x.is_finite()).then(|| v.map(f64::from))
}

fn add_origin(value: [f64; 3], origin: [i32; 3]) -> [f64; 3] {
    std::array::from_fn(|i| value[i] + f64::from(origin[i]))
}

fn native_id_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn content_csv(mod_root: &Path, native_id: &str) -> Option<PathBuf> {
    if !native_id_valid(native_id) {
        return None;
    }
    Some(
        mod_root
            .parent()?
            .parent()?
            .parent()?
            .parent()?
            .join("Content")
            .join("external")
            .join("levels")
            .join(format!("{native_id}.csv")),
    )
}

fn collect_sample(mod_root: &Path) -> Option<Sample> {
    let controller = find_first("PC_MainMenu_C");
    let controller = if controller.valid() {
        controller
    } else {
        find_first("PlayerController")
    };
    let world = controller.world();
    if !world.valid() || controller.world() != world {
        return None;
    }
    let gameplay = find("/Script/Engine.Default__GameplayStatics");
    let instance = gameplay
        .call(
            "GetGameInstance",
            &[Arg::object("WorldContextObject", world)],
            "ReturnValue",
        )?
        .object()?;
    let mode = gameplay
        .call(
            "GetGameMode",
            &[Arg::object("WorldContextObject", world)],
            "ReturnValue",
        )?
        .object()?;
    if !instance.valid()
        || !mode.valid()
        || instance.world() != world
        || mode.world() != world
        || mode.class_name() != "GameModeSinglePlayer_C"
        || instance.get_bool("isLoadingLevel") != Some(false)
    {
        return None;
    }
    let native_id =
        instance.get_string("currentlLevelID.levelName_16_56B9FAFA4240C9D92AB904AE3B064569")?;
    if !native_id_valid(&native_id) {
        return None;
    }
    let origin = gameplay
        .call(
            "GetWorldOriginLocation",
            &[Arg::object("WorldContextObject", world)],
            "ReturnValue",
        )?
        .int_vec3()?;
    let start = find_first("startLine_C");
    if !start.valid() || start.world() != world {
        return None;
    }
    let values = start.call_multi(
        "calculateSpawnLocation",
        &[],
        &["spawnLocation", "spawnRotation"],
    )?;
    let [position, rotation] = values.as_slice() else {
        return None;
    };
    let start = add_origin(finite(position.vec3()?)?, origin);
    let rotation = finite(rotation.vec3()?)?;
    let finish = find_first("finishLine_C");
    if !finish.valid() || finish.world() != world {
        return None;
    }
    let mesh = finish.get_object("finishLineMesh");
    if !mesh.valid() || mesh.world() != world {
        return None;
    }
    let system = find("/Script/Engine.Default__KismetSystemLibrary");
    let values = system.call_multi(
        "GetComponentBounds",
        &[Arg::object("Component", mesh)],
        &["Origin", "BoxExtent", "SphereRadius"],
    )?;
    let [center, extent, radius] = values.as_slice() else {
        return None;
    };
    let center = finite(center.vec3()?)?;
    let extent = finite(extent.vec3()?)?;
    let radius = radius.float()?;
    if !radius.is_finite() || extent.iter().any(|v| *v < 0.0) {
        return None;
    }
    let min = add_origin(std::array::from_fn(|i| center[i] - extent[i]), origin);
    let max = add_origin(std::array::from_fn(|i| center[i] + extent[i]), origin);
    let timestamp_unix_seconds = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Sample {
        csv_path: content_csv(mod_root, &native_id),
        world_identity: world.0,
        observation: Observation {
            native_id,
            start,
            rotation,
            observed_finish_min: min,
            observed_finish_max: max,
            world_origin: origin,
            finish_actor_name: finish.name(),
            finish_component_name: mesh.name(),
            timestamp_unix_seconds,
            provenance: "passive_native_observation",
            approval_required: true,
            approved: false,
            finish_bounds_kind: "component_bounds_observation",
            csv_sha256: None,
            csv_bytes: None,
        },
    })
}

fn journal_worker(root: PathBuf, rx: mpsc::Receiver<Sample>) {
    let mut dedupe = HashSet::new();
    while let Ok(mut sample) = rx.recv() {
        if let Some(path) = sample.csv_path.take() {
            attach_csv(&mut sample.observation, &path);
        }
        let key = format!(
            "{}:{}",
            sample.observation.native_id,
            sample.observation.csv_sha256.as_deref().unwrap_or("none")
        );
        if dedupe.len() >= DEDUPE_LIMIT || dedupe.contains(&key) {
            continue;
        }
        if append_owned(&root, &sample.observation).is_ok() {
            dedupe.insert(key);
        }
    }
}

fn attach_csv(observation: &mut Observation, path: &Path) {
    let Some((hash, bytes)) = hash_regular_csv(path) else {
        return;
    };
    // This identifies only observed installed-file bytes, never loaded content
    // or collision/map approval evidence.
    observation.csv_sha256 = Some(hash);
    observation.csv_bytes = Some(bytes);
}

#[cfg(windows)]
fn hash_regular_csv(path: &Path) -> Option<(String, u64)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let before = file.metadata().ok()?;
    if !before.file_type().is_file()
        || before.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || before.len() == 0
        || before.len() > 128 * 1024 * 1024
    {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > before.len() {
            return None;
        }
        hasher.update(&buf[..read]);
    }
    let after = file.metadata().ok()?;
    (total == before.len()
        && after.len() == before.len()
        && after.modified().ok()? == before.modified().ok()?)
    .then(|| (format!("{:x}", hasher.finalize()), total))
}

#[cfg(not(windows))]
fn hash_regular_csv(path: &Path) -> Option<(String, u64)> {
    let before = fs::symlink_metadata(path).ok()?;
    if !before.file_type().is_file()
        || before.file_type().is_symlink()
        || before.len() == 0
        || before.len() > 128 * 1024 * 1024
    {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.file_type().is_file() || opened.len() != before.len() {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > opened.len() {
            return None;
        }
        hasher.update(&buf[..read]);
    }
    let after = file.metadata().ok()?;
    (total == opened.len()
        && after.len() == opened.len()
        && after.modified().ok()? == opened.modified().ok()?)
    .then(|| (format!("{:x}", hasher.finalize()), total))
}

fn append_owned(root: &Path, observation: &Observation) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    if !safe_owned_directory(root) {
        return Err(std::io::Error::other(
            "observation directory is not a regular directory",
        ));
    }
    let payload = serde_json::to_vec_pretty(observation).map_err(std::io::Error::other)?;
    for _ in 0..16 {
        let id = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let final_path = root.join(format!(
            "observation-{}-{id}.json",
            observation.timestamp_unix_seconds
        ));
        let temporary = root.join(format!(
            ".observation-{}-{id}.tmp",
            observation.timestamp_unix_seconds
        ));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = file.write_all(&payload).and_then(|_| file.sync_data());
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        match publish_temp_no_clobber(&temporary, &final_path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temporary);
            }
            Err(error) => {
                let _ = fs::remove_file(&temporary);
                return Err(error);
            }
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "observation name collision",
    ))
}

/// Atomically publishes a fully synced, owned temporary file without ever
/// replacing an existing evidence record. Hard links fail closed on filesystems
/// that cannot provide this no-clobber finalization guarantee.
fn publish_temp_no_clobber(temporary: &Path, final_path: &Path) -> std::io::Result<()> {
    fs::hard_link(temporary, final_path)?;
    fs::remove_file(temporary)
}

#[cfg(windows)]
fn safe_owned_directory(path: &Path) -> bool {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()
        .and_then(|file| file.metadata().ok())
        .is_some_and(|metadata| {
            metadata.file_type().is_dir()
                && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        })
}

#[cfg(not(windows))]
fn safe_owned_directory(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.file_type().is_dir() && !metadata.file_type().is_symlink())
}

#[cfg(test)]
#[path = "../../tests/unit/game/observations.rs"]
mod tests;
