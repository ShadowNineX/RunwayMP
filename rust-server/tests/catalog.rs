use runwaymp_server::{
    catalog::{ApprovedContent, Catalog, MAX_CATALOG_ENTRIES, parse_page_query},
    platform::MapRevision,
};
use sha2::{Digest, Sha256};
use std::fs;

fn revision(id: &str) -> MapRevision {
    MapRevision {
        id: id.into(),
        revision: "rev".into(),
        build_identifier: id.into(),
        sha256: "a".repeat(64),
        display_name: id.into(),
        download_url: String::new(),
        custom_content: false,
        local_campaign: false,
        max_bytes: 1,
        start: [0.; 3],
        rotation: [0.; 3],
        finish_min: [0.; 3],
        finish_max: [0.; 3],
        modes: vec!["retry".into(), "one_life".into()],
    }
}

#[test]
fn compact_pages_are_sorted_hashed_and_bounded() {
    let catalog = Catalog::new(
        (0..130)
            .rev()
            .map(|n| revision(&format!("map-{n:03}")))
            .collect(),
        false,
    )
    .unwrap();
    let page = catalog.page(0, 128).unwrap();
    assert_eq!(page.total, 130);
    assert_eq!(page.maps.first().unwrap().id, "map-000");
    assert_eq!(page.maps.len(), 128);
    assert_eq!(page.next_offset, Some(128));
    assert_eq!(catalog.page(128, 128).unwrap().maps.len(), 2);
    assert_eq!(catalog.page(128, 128).unwrap().snapshot, page.snapshot);
    assert!(catalog.page(131, 1).is_err());
    assert!(catalog.page(0, 129).is_err());
}

#[test]
fn strict_catalog_rejects_paths_duplicate_custom_and_local_policy_mistakes() {
    let mut bad = revision("../escape");
    assert!(Catalog::new(vec![bad.clone()], false).is_err());
    bad.id = "map".into();
    assert!(Catalog::new(vec![bad.clone(), bad], false).is_err());
    let mut local = revision("local");
    local.local_campaign = true;
    assert!(Catalog::new(vec![local.clone()], false).is_err());
    assert!(Catalog::new(vec![local], true).is_ok());
    let mut custom = revision("custom");
    custom.custom_content = true;
    custom.download_url = "http://localhost/map.csv".into();
    assert!(Catalog::new(vec![custom], true).is_err());
}

#[test]
fn query_parser_rejects_duplicate_invalid_and_over_limit_values() {
    assert_eq!(parse_page_query("offset=3&limit=4").unwrap(), (3, 4));
    for query in [
        "offset=3&offset=4",
        "offset=-1",
        "limit=0",
        "limit=129",
        "offset=9000",
    ] {
        assert!(parse_page_query(query).is_err(), "{query}");
    }
}

#[test]
fn frozen_custom_bytes_are_served_by_exact_hash_only() {
    let temp = std::env::temp_dir().join(format!("runwaymp-catalog-test-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let bytes = b"metadata,a\nstartLine,0,0,0,0,0,0,1,1,1\n".to_vec();
    let hash = format!("{:x}", Sha256::digest(&bytes));
    fs::write(temp.join(&hash), &bytes).unwrap();
    let mut map = revision("custom");
    map.custom_content = true;
    map.download_url = "https://example.invalid/maps/custom.csv".into();
    map.sha256 = hash.clone();
    map.max_bytes = bytes.len() as u64;
    let catalog = Catalog::new(vec![map], false).unwrap();
    let frozen = ApprovedContent::load(&temp, &catalog, 1024).unwrap();
    fs::write(temp.join(&hash), b"changed").unwrap();
    let response = frozen.respond("GET", &format!("/v1/content/{hash}"));
    assert_eq!(response.status, 200);
    assert_eq!(response.body.unwrap().as_ref(), bytes.as_slice());
    assert_eq!(
        frozen.respond("HEAD", &format!("/v1/content/{hash}")).body,
        None
    );
    assert_eq!(frozen.respond("GET", "/v1/content/not-a-hash").status, 404);
    assert_eq!(
        frozen
            .respond("POST", &format!("/v1/content/{hash}"))
            .status,
        405
    );
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn catalogue_capacity_is_explicit() {
    let maps = (0..=MAX_CATALOG_ENTRIES)
        .map(|n| revision(&format!("map-{n}")))
        .collect();
    assert!(Catalog::new(maps, false).is_err());
}
