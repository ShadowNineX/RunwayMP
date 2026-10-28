use super::*;

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "runwaymp-{label}-{}-{nonce}-{}",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    root
}

fn sample(timestamp: u64, world_identity: u64) -> Sample {
    Sample {
        world_identity,
        csv_path: None,
        observation: Observation {
            native_id: "map".into(),
            start: [1.0, 2.0, 3.0],
            rotation: [4.0, 5.0, 6.0],
            observed_finish_min: [7.0, 8.0, 9.0],
            observed_finish_max: [10.0, 11.0, 12.0],
            world_origin: [13, 14, 15],
            finish_actor_name: "finish".into(),
            finish_component_name: "mesh".into(),
            timestamp_unix_seconds: timestamp,
            provenance: "passive_native_observation",
            approval_required: true,
            approved: false,
            finish_bounds_kind: "component_bounds_observation",
            csv_sha256: None,
            csv_bytes: None,
        },
    }
}

#[test]
fn same_geometry_with_a_new_timestamp_becomes_journal_ready_on_second_sample() {
    let first = sample(10, 101);
    let second = sample(11, 101);
    assert!(!ready_to_journal(None, &first));
    assert!(ready_to_journal(Some(&first), &second));
}

#[test]
fn a_world_replacement_never_counts_as_a_stable_sample() {
    let first = sample(10, 101);
    let second = sample(11, 202);
    assert!(!ready_to_journal(Some(&first), &second));
}

#[test]
fn disabled_config_does_nothing() {
    let root = test_root("observer-disabled");
    fs::write(
        root.join("client.json"),
        br#"{"capture_map_metadata":false}"#,
    )
    .unwrap();
    let observer = NativeMapObserver::new(root.clone());
    assert!(observer.tx.is_none());
    assert!(!root.join("observations").exists());
    drop(observer);
    let _ = fs::remove_dir_all(root);
}
#[test]
fn record_never_approves_component_bounds() {
    let record = Observation {
        native_id: "map".into(),
        start: [0.; 3],
        rotation: [0.; 3],
        observed_finish_min: [0.; 3],
        observed_finish_max: [0.; 3],
        world_origin: [0; 3],
        finish_actor_name: String::new(),
        finish_component_name: String::new(),
        timestamp_unix_seconds: 1,
        provenance: "passive_native_observation",
        approval_required: true,
        approved: false,
        finish_bounds_kind: "component_bounds_observation",
        csv_sha256: None,
        csv_bytes: None,
    };
    let json = serde_json::to_value(record).unwrap();
    assert_eq!(json["approved"], false);
    assert_eq!(json["approval_required"], true);
}
#[test]
fn world_origin_conversion_is_f64_exact() {
    assert_eq!(
        add_origin([0.5, -1.25, 3.0], [10, -20, 30]),
        [10.5, -21.25, 33.0]
    );
}
#[test]
fn malformed_bounds_are_rejected() {
    assert!(finite([f32::NAN, 1., 2.]).is_none());
    assert!(finite([1., 2., 3.]).is_some());
}
#[test]
fn owned_append_never_overwrites() {
    let root = test_root("observer");
    let record = Observation {
        native_id: "map".into(),
        start: [0.; 3],
        rotation: [0.; 3],
        observed_finish_min: [0.; 3],
        observed_finish_max: [0.; 3],
        world_origin: [0; 3],
        finish_actor_name: String::new(),
        finish_component_name: String::new(),
        timestamp_unix_seconds: 1,
        provenance: "passive_native_observation",
        approval_required: true,
        approved: false,
        finish_bounds_kind: "component_bounds_observation",
        csv_sha256: None,
        csv_bytes: None,
    };
    let reserved_id = NEXT_FILE.load(Ordering::Relaxed);
    let reserved = root.join(format!("observation-1-{reserved_id}.json"));
    fs::write(&reserved, b"existing evidence").unwrap();
    append_owned(&root, &record).unwrap();
    assert_eq!(fs::read(&reserved).unwrap(), b"existing evidence");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    assert!(fs::read_dir(&root).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")
    }));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn atomic_finalization_refuses_an_existing_record() {
    let root = test_root("observer-finalize");
    let temporary = root.join("owned.tmp");
    let final_path = root.join("record.json");
    fs::write(&temporary, b"new").unwrap();
    fs::write(&final_path, b"existing").unwrap();
    assert_eq!(
        publish_temp_no_clobber(&temporary, &final_path)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&final_path).unwrap(), b"existing");
    let _ = fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn owned_journal_rejects_a_junction_without_writing_its_target() {
    let root = test_root("junction");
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
    assert!(!safe_owned_directory(&junction));
    let record = sample(1, 1).observation;
    assert!(append_owned(&junction, &record).is_err());
    assert_eq!(fs::read(target.join("sentinel.txt")).unwrap(), b"preserve");
    assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    fs::remove_dir(&junction).unwrap();
    fs::remove_dir_all(root).unwrap();
}
