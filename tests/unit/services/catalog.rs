use super::*;
const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
fn campaign() -> CampaignCandidate {
    CampaignCandidate {
        real_id: "0:0".into(),
        native_id: "level_one".into(),
        display_name: "Level One".into(),
        path: "level_one.csv".into(),
        sha256: HASH.into(),
        bytes: 12,
        approval_required: true,
    }
}
fn online() -> OnlineCandidate {
    OnlineCandidate {
        source: "custom_server_public".into(),
        source_identity: "https://maps.example".into(),
        encoded_id: "T25saW5lIE1hcA==".into(),
        encoded_author: "YQ==".into(),
        sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        bytes: 20,
        approval_required: true,
    }
}
fn approval(id: String, sha: String, name: Option<&str>) -> Approval {
    Approval {
        id,
        sha256: sha,
        display_name: name.map(str::to_owned),
        approved: true,
        build_identifier: None,
        start: Some([1.0, 2.0, 3.0]),
        rotation: Some([0.0, 90.0, 0.0]),
        finish_min: Some([4.0, 5.0, 6.0]),
        finish_max: Some([7.0, 8.0, 9.0]),
        modes: vec!["retry".into()],
        evidence: "manual course review 2026-10-28".into(),
    }
}
#[test]
fn composes_campaign_and_online_catalog() {
    let c = campaign();
    let o = online();
    let oi = online_id(&o.source_identity, &o.encoded_id);
    let data = ApprovalMetadata {
        approvals: vec![
            approval(c.native_id.clone(), c.sha256.clone(), Some("Level One")),
            approval(oi.clone(), o.sha256.clone(), Some("Online Map")),
        ],
    };
    let got = build_catalog(
        &[c],
        &[o],
        &data,
        BuildOptions {
            content_base_url: Some("https://operator.example/"),
            allow_loopback_http: false,
        },
    )
    .unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].id, "level_one");
    assert_eq!(got[1].id, oi);
    assert_eq!(
        got[1].download_url,
        format!("https://operator.example/v1/content/{}", got[1].sha256)
    );
    assert_eq!(got[0].revision, got[0].sha256);
}
#[test]
fn missing_approval_fails_entire_catalog() {
    let c = campaign();
    assert!(
        build_catalog(
            &[c],
            &[],
            &ApprovalMetadata { approvals: vec![] },
            BuildOptions::default()
        )
        .is_err()
    );
}
#[test]
fn mismatched_identity_or_hash_is_not_an_approval() {
    let c = campaign();
    let data = ApprovalMetadata {
        approvals: vec![approval(
            c.native_id.clone(),
            "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into(),
            Some("Level One"),
        )],
    };
    assert!(
        build_catalog(&[c], &[], &data, BuildOptions::default())
            .unwrap_err()
            .contains("matching approval")
    );
}
#[test]
fn rejects_invalid_geometry_modes_url_and_duplicates() {
    let c = campaign();
    let mut a = approval(c.native_id.clone(), c.sha256.clone(), Some("Level One"));
    a.finish_min = Some([8.0, 0.0, 0.0]);
    a.finish_max = Some([7.0, 0.0, 0.0]);
    assert!(
        build_catalog(
            std::slice::from_ref(&c),
            &[],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions::default()
        )
        .is_err()
    );
    let mut a = approval(c.native_id.clone(), c.sha256.clone(), Some("Level One"));
    a.modes = vec!["teleport".into()];
    assert!(
        build_catalog(
            std::slice::from_ref(&c),
            &[],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions::default()
        )
        .is_err()
    );
    let o = online();
    let a = approval(
        online_id(&o.source_identity, &o.encoded_id),
        o.sha256.clone(),
        Some("Online Map"),
    );
    assert!(
        build_catalog(
            &[],
            &[o],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions {
                content_base_url: Some("http://operator.example"),
                allow_loopback_http: false,
            }
        )
        .is_err()
    );
    let o = online();
    let a = approval(
        online_id(&o.source_identity, &o.encoded_id),
        o.sha256.clone(),
        Some("Online Map"),
    );
    assert!(
        build_catalog(
            &[],
            &[o],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions {
                content_base_url: Some("https://operator.example/api"),
                allow_loopback_http: false,
            }
        )
        .is_err()
    );
    let o = online();
    let a = approval(
        online_id(&o.source_identity, &o.encoded_id),
        o.sha256.clone(),
        Some("Online Map"),
    );
    assert!(
        build_catalog(
            &[],
            &[o],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions {
                content_base_url: Some("http://127.0.0.1:8080"),
                allow_loopback_http: true
            }
        )
        .is_ok()
    );
    let mut c = campaign();
    c.sha256 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into();
    let a = approval(c.native_id.clone(), c.sha256.clone(), Some("Level One"));
    assert!(
        build_catalog(
            &[c],
            &[],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions::default()
        )
        .is_err()
    );
    let c = campaign();
    let mut a = approval(c.native_id.clone(), c.sha256.clone(), Some("Level One"));
    a.build_identifier = Some("1.2.3/release".into());
    assert_eq!(
        build_catalog(
            std::slice::from_ref(&c),
            &[],
            &ApprovalMetadata { approvals: vec![a] },
            BuildOptions::default()
        )
        .unwrap()[0]
            .build_identifier,
        "1.2.3/release"
    );
    let a = approval(c.native_id.clone(), c.sha256.clone(), Some("Level One"));
    assert!(
        build_catalog(
            &[c],
            &[],
            &ApprovalMetadata {
                approvals: vec![a.clone(), a]
            },
            BuildOptions::default()
        )
        .is_err()
    );
}
#[test]
fn rejects_native_traversal_and_template_cannot_publish() {
    let mut c = campaign();
    c.native_id = "../escape".into();
    assert!(metadata_template(&[c], &[]).is_err());
    let c = campaign();
    let template = metadata_template(std::slice::from_ref(&c), &[]).unwrap();
    assert!(!template.approvals[0].approved);
    assert!(template.approvals[0].start.is_none());
    assert!(build_catalog(&[c], &[], &template, BuildOptions::default()).is_err());
}
