use super::*;

pub(super) fn no_mutation_hook() {}
use std::thread;
const LEVEL: &[u8] = b"metadata,difficultyMultiplier,0.8,associatedSong,None,isCampaign,1\nVectorVariables,heightFogColor,0,0.1,0.2,sunColor,1,0,0\ndeleterPoints,timePoints,0,1,posPoints,1,2\nstartLine,0,1,2,0,0,0,1,1,1\nfinishLine,10,1,2,0,0,0,1,1,1\nmultiCube,5,1,2,0,0,0,1,1,1\n";
fn wait(cache: &ContentCache) -> Result {
    for _ in 0..100 {
        if let Some(result) = cache.take_results().pop() {
            return result;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("cache result timed out")
}
fn fixture_root(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "runwaymp-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}
fn level(seed: u8) -> Vec<u8> {
    std::str::from_utf8(LEVEL)
        .unwrap()
        .replacen("0.8", &format!("0.{seed}"), 1)
        .into_bytes()
}
fn native_state(protection: NativeProtection) -> Arc<(Mutex<State>, Condvar)> {
    Arc::new((
        Mutex::new(State {
            native_protection: protection,
            ..State::default()
        }),
        Condvar::new(),
    ))
}
#[test]
fn validates_native_fixtures() {
    assert!(ContentCache::valid_level_csv(LEVEL));
    assert!(ContentCache::plain_json(b"{}"));
    assert!(!ContentCache::plain_json(b"{not-json}"));
    assert!(!ContentCache::plain_json(b"\xff"));
    assert!(!ContentCache::valid_https_url(
        "http://maps.example.invalid/map.csv"
    ));
    assert!(ContentCache::hash_matches(
        b"{}",
        "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
    ));
    assert!(!ContentCache::valid_level_csv(b"metadata,x,1\nVectorVariables,x,1,2,3\ndeleterPoints,x,1\nstartLine,0,1,2,0,0,0,1,1,1\nfinishLine,nan,1,2,0,0,0,1,1,1\nmultiCube,0,1,2,0,0,0,1,1,1\n"));
}
#[test]
fn content_http_requires_explicit_literal_loopback_permission() {
    let manifest = |url: &str, allow| {
        Manifest::new(url.into(), "a".repeat(64), 1024).with_loopback_http(allow)
    };
    for url in ["http://127.0.0.1/map.csv", "http://[::1]/map.csv"] {
        assert!(!ContentCache::valid_download_url(&manifest(url, false)));
        assert!(ContentCache::valid_download_url(&manifest(url, true)));
    }
    for url in [
        "http://example.com/map.csv",
        "http://localhost/map.csv",
        "http://127.0.0.1.evil/map.csv",
        "http://user@127.0.0.1/map.csv",
        "http://127.0.0.1:0/map.csv",
        "http://127.0.0.1/map.csv?token=x",
    ] {
        assert!(
            !ContentCache::valid_download_url(&manifest(url, true)),
            "{url}"
        );
    }
    assert!(ContentCache::valid_download_url(&manifest(
        "https://maps.example/map.csv",
        false
    )));
}

#[test]
fn local_development_download_verifies_and_stages_actual_csv() {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut headers = Vec::new();
        let mut byte = [0u8; 1];
        while !headers.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            headers.push(byte[0]);
        }
        assert!(headers.starts_with(b"GET /v1/content/"));
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            LEVEL.len()
        )
        .unwrap();
        stream.write_all(LEVEL).unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "runwaymp-local-download-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let native = root.join("native");
    fs::create_dir_all(&native).unwrap();
    let cache = ContentCache::new(root.clone());
    let hash = ContentCache::sha256_hex(LEVEL);
    let manifest = Manifest::new(
        format!("http://{address}/v1/content/{hash}"),
        hash.clone(),
        LEVEL.len() as u64,
    )
    .with_loopback_http(true);
    assert!(cache.download(1, manifest, Some(native.clone())));
    let result = wait(&cache);
    assert!(result.error.is_empty(), "{}", result.error);
    assert_eq!(fs::read(&result.native_path).unwrap(), LEVEL);
    assert!(result.native_path.starts_with(&native));
    server.join().unwrap();
    drop(cache);
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn cached_level_stages_and_stale_work_is_suppressed() {
    let root = std::env::temp_dir().join(format!(
        "runwaymp-content-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cache_dir = root.join("content-cache");
    let native = root.join("native");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::create_dir(&native).unwrap();
    let hash = ContentCache::sha256_hex(LEVEL);
    let cached = cache_dir.join(format!("{hash}.csv"));
    fs::write(&cached, LEVEL).unwrap();
    let cache = ContentCache::new(root.clone());
    let manifest = Manifest::new(
        "https://maps.example.invalid/map.csv".into(),
        hash.clone(),
        LEVEL.len() as u64,
    );
    assert!(cache.download(10, manifest.clone(), Some(native.clone())));
    let result = wait(&cache);
    assert!(result.error.is_empty());
    assert_eq!(result.path, cached);
    assert_eq!(
        result.native_path,
        native.join(format!("runwaymp-{hash}.csv"))
    );
    fs::write(&result.native_path, b"user file").unwrap();
    assert!(cache.download(11, manifest.clone(), Some(native.clone())));
    assert!(!wait(&cache).error.is_empty());
    assert!(cache.download(12, manifest, Some(native)));
    cache.cancel(13);
    thread::sleep(Duration::from_millis(20));
    assert!(cache.take_results().is_empty());
    drop(cache);
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn local_verification_returns_only_approved_csv() {
    let root = std::env::temp_dir().join(format!(
        "runwaymp-local-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let level = root.join("campaign.csv");
    fs::write(&level, LEVEL).unwrap();
    let hash = ContentCache::sha256_hex(LEVEL);
    let cache = ContentCache::new(root.clone());
    assert!(cache.verify_local(
        1,
        level.clone(),
        Manifest::new(String::new(), hash.clone(), LEVEL.len() as u64)
    ));
    let ok = wait(&cache);
    assert!(ok.error.is_empty());
    assert_eq!(ok.path, level);
    assert_eq!(ok.native_path, ok.path);
    assert!(cache.verify_local(
        2,
        root.join("campaign.csv"),
        Manifest::new(String::new(), "a".repeat(64), LEVEL.len() as u64)
    ));
    let bad = wait(&cache);
    assert!(!bad.error.is_empty());
    assert!(bad.path.as_os_str().is_empty());
    assert!(bad.native_path.as_os_str().is_empty());
    drop(cache);
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn existing_cache_hash_is_allowed_at_file_quota_but_new_hash_is_not() {
    let root = std::env::temp_dir().join(format!(
        "runwaymp-quota-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let hash = ContentCache::sha256_hex(LEVEL);
    let final_path = root.join(format!("{hash}.csv"));
    fs::write(&final_path, LEVEL).unwrap();
    for index in 0..511u32 {
        let name = format!("{:064x}.csv", index);
        if name != final_path.file_name().unwrap().to_string_lossy() {
            fs::write(root.join(name), b"x").unwrap();
        }
    }
    let generation = AtomicU64::new(1);
    assert!(cache_quota_allows(
        &root,
        &final_path,
        LEVEL.len() as u64,
        &generation,
        1,
        CACHE_QUOTA,
    ));
    let fresh = root.join(format!("{}.csv", "b".repeat(64)));
    assert!(!cache_quota_allows(
        &root,
        &fresh,
        LEVEL.len() as u64,
        &generation,
        1,
        CACHE_QUOTA,
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cache_prunes_oldest_verified_owned_map_to_reclaim_new_hash_space() {
    let root = fixture_root("cache-evict");
    fs::create_dir(&root).unwrap();
    let old = level(1);
    let recent = level(2);
    let incoming = level(3);
    let old_hash = ContentCache::sha256_hex(&old);
    let recent_hash = ContentCache::sha256_hex(&recent);
    let incoming_hash = ContentCache::sha256_hex(&incoming);
    fs::write(root.join(format!("{old_hash}.csv")), &old).unwrap();
    thread::sleep(Duration::from_millis(10));
    fs::write(root.join(format!("{recent_hash}.csv")), &recent).unwrap();
    let generation = AtomicU64::new(7);
    assert!(cache_quota_allows(
        &root,
        &root.join(format!("{incoming_hash}.csv")),
        incoming.len() as u64,
        &generation,
        7,
        Quota {
            bytes: (old.len() + recent.len()) as u64,
            files: 2,
        },
    ));
    assert!(!root.join(format!("{old_hash}.csv")).exists());
    assert!(root.join(format!("{recent_hash}.csv")).exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_stage_preserves_requested_and_active_verified_maps() {
    let root = fixture_root("native-protected");
    fs::create_dir(&root).unwrap();
    let active = level(1);
    let evictable = level(2);
    let requested = level(3);
    let active_hash = ContentCache::sha256_hex(&active);
    let evictable_hash = ContentCache::sha256_hex(&evictable);
    let requested_hash = ContentCache::sha256_hex(&requested);
    fs::write(root.join(format!("runwaymp-{active_hash}.csv")), &active).unwrap();
    thread::sleep(Duration::from_millis(10));
    fs::write(
        root.join(format!("runwaymp-{evictable_hash}.csv")),
        &evictable,
    )
    .unwrap();
    let generation = AtomicU64::new(2);
    let state = native_state(NativeProtection::Known(active_hash.clone()));
    assert_eq!(
        stage_native(
            &root,
            &requested_hash,
            &requested,
            &state,
            &generation,
            2,
            Quota {
                bytes: (active.len() + evictable.len()) as u64,
                files: 2,
            },
        ),
        Some(root.join(format!("runwaymp-{requested_hash}.csv")))
    );
    assert!(root.join(format!("runwaymp-{active_hash}.csv")).exists());
    assert!(!root.join(format!("runwaymp-{evictable_hash}.csv")).exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_identity_updates_are_lexical_and_fail_closed() {
    let root = fixture_root("native-identity");
    let cache = ContentCache::new(root);
    let hash = ContentCache::sha256_hex(LEVEL);
    cache.protect_native_level(&format!("runwaymp-{hash}"));
    cache.protect_native_level("");
    cache.protect_native_level("MainMenu");
    assert_eq!(
        native_protected_hash(&cache.state).as_deref(),
        Some(hash.as_str())
    );
    cache.mark_native_identity_unknown();
    assert_eq!(native_protected_hash(&cache.state), None);
    cache.confirm_no_native_level();
    assert_eq!(native_protected_hash(&cache.state).as_deref(), Some(""));
}

#[test]
fn altered_and_unrelated_csv_files_are_never_evicted() {
    let root = fixture_root("unowned");
    fs::create_dir(&root).unwrap();
    let altered_hash = ContentCache::sha256_hex(&level(1));
    let altered = root.join(format!("{altered_hash}.csv"));
    let unrelated = root.join("someone-elses-map.csv");
    fs::write(&altered, b"edited by a user").unwrap();
    fs::write(&unrelated, LEVEL).unwrap();
    let incoming = level(2);
    let incoming_hash = ContentCache::sha256_hex(&incoming);
    let generation = AtomicU64::new(4);
    assert!(!cache_quota_allows(
        &root,
        &root.join(format!("{incoming_hash}.csv")),
        incoming.len() as u64,
        &generation,
        4,
        Quota {
            bytes: 1024 * 1024,
            files: 1,
        },
    ));
    assert_eq!(fs::read(&altered).unwrap(), b"edited by a user");
    assert!(unrelated.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_generation_cannot_prune_cache_files() {
    let root = fixture_root("stale-prune");
    fs::create_dir(&root).unwrap();
    let old = level(1);
    let old_hash = ContentCache::sha256_hex(&old);
    let old_path = root.join(format!("{old_hash}.csv"));
    fs::write(&old_path, &old).unwrap();
    let incoming = level(2);
    let generation = AtomicU64::new(9);
    assert!(!cache_quota_allows(
        &root,
        &root.join(format!("{}.csv", ContentCache::sha256_hex(&incoming))),
        incoming.len() as u64,
        &generation,
        8,
        Quota {
            bytes: old.len() as u64,
            files: 1,
        },
    ));
    assert!(old_path.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generation_change_between_validation_and_delete_prevents_eviction() {
    let root = fixture_root("generation-race");
    fs::create_dir(&root).unwrap();
    let old = level(1);
    let old_hash = ContentCache::sha256_hex(&old);
    let old_path = root.join(format!("{old_hash}.csv"));
    fs::write(&old_path, &old).unwrap();
    let incoming = level(2);
    let incoming_hash = ContentCache::sha256_hex(&incoming);
    let generation = AtomicU64::new(1);
    let state = native_state(NativeProtection::ConfirmedNone);
    let switch_generation = || generation.store(2, Ordering::Release);
    assert!(!prune_for_space(
        PruneContext {
            directory: &root,
            destination: &root.join(format!("{incoming_hash}.csv")),
            incoming: incoming.len() as u64,
            requested_hash: &incoming_hash,
            generation: &generation,
            request_generation: 1,
            quota: Quota {
                bytes: old.len() as u64,
                files: 1
            },
            allow_eviction: true,
            state: &state,
            native_identity_protection: false,
            before_mutation: &switch_generation,
        },
        |path| path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| &name[..64]),
    ));
    assert!(old_path.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn active_map_change_between_validation_and_delete_prevents_native_eviction() {
    let root = fixture_root("identity-race");
    fs::create_dir(&root).unwrap();
    let old = level(1);
    let old_hash = ContentCache::sha256_hex(&old);
    let old_path = root.join(format!("runwaymp-{old_hash}.csv"));
    fs::write(&old_path, &old).unwrap();
    let incoming = level(2);
    let incoming_hash = ContentCache::sha256_hex(&incoming);
    let generation = AtomicU64::new(1);
    let state = native_state(NativeProtection::ConfirmedNone);
    let activate_old = || {
        state.0.lock().unwrap().native_protection = NativeProtection::Known(old_hash.clone());
    };
    assert!(!prune_for_space(
        PruneContext {
            directory: &root,
            destination: &root.join(format!("runwaymp-{incoming_hash}.csv")),
            incoming: incoming.len() as u64,
            requested_hash: &incoming_hash,
            generation: &generation,
            request_generation: 1,
            quota: Quota {
                bytes: old.len() as u64,
                files: 1
            },
            allow_eviction: true,
            state: &state,
            native_identity_protection: true,
            before_mutation: &activate_old,
        },
        |path| path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(native_stage_hash),
    ));
    assert!(old_path.exists());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn directory_guard_blocks_replacement_through_content_publication() {
    let root = fixture_root("directory-lease");
    let moved = root.with_extension("moved");
    fs::create_dir(&root).unwrap();
    let guard = DirectoryGuard::open(&root).unwrap();
    assert!(fs::rename(&root, &moved).is_err());
    let hash = ContentCache::sha256_hex(LEVEL);
    let destination = root.join(format!("{hash}.csv"));
    let generation = AtomicU64::new(1);
    let state = native_state(NativeProtection::ConfirmedNone);
    assert!(cache_quota_allows_with_state(
        &root,
        &destination,
        LEVEL.len() as u64,
        &generation,
        1,
        CACHE_QUOTA,
        &state,
    ));
    assert!(fs::rename(&root, &moved).is_err());
    assert!(atomic_write_new_current(
        &destination,
        LEVEL,
        &state,
        &generation,
        1,
    ));
    assert_eq!(fs::read(&destination).unwrap(), LEVEL);
    assert!(fs::rename(&root, &moved).is_err());
    drop(guard);
    fs::rename(&root, &moved).unwrap();
    assert_eq!(fs::read(moved.join(format!("{hash}.csv"))).unwrap(), LEVEL);
    fs::remove_dir_all(moved).unwrap();
}

#[cfg(windows)]
#[test]
fn verified_handle_blocks_replacement_before_exact_handle_delete() {
    let root = fixture_root("handle-swap");
    fs::create_dir(&root).unwrap();
    let old = level(1);
    let old_hash = ContentCache::sha256_hex(&old);
    let old_path = root.join(format!("{old_hash}.csv"));
    fs::write(&old_path, &old).unwrap();
    let incoming = level(2);
    let incoming_hash = ContentCache::sha256_hex(&incoming);
    let generation = AtomicU64::new(1);
    let state = native_state(NativeProtection::ConfirmedNone);
    let replacement_path = root.parent().unwrap().join(format!(
        "runwaymp-user-replacement-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::write(&replacement_path, b"user replacement").unwrap();
    let replacement = Arc::new(Mutex::new(None));
    let replacement_result = Arc::clone(&replacement);
    let attempt_swap = || {
        *replacement_result.lock().unwrap() = Some(fs::rename(&replacement_path, &old_path));
    };
    assert!(prune_for_space(
        PruneContext {
            directory: &root,
            destination: &root.join(format!("{incoming_hash}.csv")),
            incoming: incoming.len() as u64,
            requested_hash: &incoming_hash,
            generation: &generation,
            request_generation: 1,
            quota: Quota {
                bytes: old.len() as u64,
                files: 1
            },
            allow_eviction: true,
            state: &state,
            native_identity_protection: false,
            before_mutation: &attempt_swap,
        },
        |path| path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| &name[..64]),
    ));
    assert!(replacement.lock().unwrap().as_ref().unwrap().is_err());
    assert!(!old_path.exists());
    assert_eq!(fs::read(&replacement_path).unwrap(), b"user replacement");
    fs::remove_file(&replacement_path).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cache_enforces_byte_and_file_quotas_with_small_fixtures() {
    let root = fixture_root("quota-boundaries");
    fs::create_dir(&root).unwrap();
    let old = level(1);
    let old_hash = ContentCache::sha256_hex(&old);
    fs::write(root.join(format!("{old_hash}.csv")), &old).unwrap();
    let incoming = level(2);
    let incoming_hash = ContentCache::sha256_hex(&incoming);
    let generation = AtomicU64::new(6);
    assert!(cache_quota_allows(
        &root,
        &root.join(format!("{incoming_hash}.csv")),
        incoming.len() as u64,
        &generation,
        6,
        Quota {
            bytes: old.len() as u64,
            files: 2,
        },
    ));
    assert!(!root.join(format!("{old_hash}.csv")).exists());
    fs::write(root.join(format!("{old_hash}.csv")), &old).unwrap();
    assert!(cache_quota_allows(
        &root,
        &root.join(format!("{incoming_hash}.csv")),
        incoming.len() as u64,
        &generation,
        6,
        Quota {
            bytes: 1024 * 1024,
            files: 1,
        },
    ));
    assert!(!root.join(format!("{old_hash}.csv")).exists());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn native_staging_rejects_directory_junctions_without_writing_the_target() {
    let root = std::env::temp_dir().join(format!(
        "runwaymp-junction-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let target = root.join("target");
    let junction = root.join("junction");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("sentinel.txt"), b"preserve").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/create_junction.ps1");
    let output = std::process::Command::new("pwsh")
        .args(["-NoProfile", "-File"])
        .arg(script)
        .arg("-FixtureRoot")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(DirectoryGuard::open(&target).is_some());
    assert!(DirectoryGuard::open(&junction).is_none());
    let generation = AtomicU64::new(1);
    assert!(
        stage_native(
            &junction,
            &ContentCache::sha256_hex(LEVEL),
            LEVEL,
            &native_state(NativeProtection::ConfirmedNone),
            &generation,
            1,
            CACHE_QUOTA,
        )
        .is_none()
    );
    assert_eq!(fs::read(target.join("sentinel.txt")).unwrap(), b"preserve");
    assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    // Remove the junction itself non-recursively before cleaning its owned
    // fixture; never recurse through a link into the target directory.
    fs::remove_dir(&junction).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

fn cache_quota_allows(
    root: &Path,
    final_path: &Path,
    incoming: u64,
    generation: &AtomicU64,
    request_generation: u64,
    quota: Quota,
) -> bool {
    let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
    cache_quota_allows_with_state(
        root,
        final_path,
        incoming,
        generation,
        request_generation,
        quota,
        &state,
    )
}
