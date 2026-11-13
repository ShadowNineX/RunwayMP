use super::*;

#[test]
fn built_in_inventory_has_all_campaign_ids_and_pinned_native_fields() {
    let inventory: Inventory =
        serde_json::from_str(include_str!("../../../config/campaign-identities.json")).unwrap();
    assert_eq!(inventory.campaigns.len(), 73);
    let ids = inventory
        .campaigns
        .iter()
        .map(|entry| entry.native_id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 73);
    let fields = entry("level1-01").unwrap().level_fields();
    assert_eq!(fields[0].1, Value::I32(1));
    assert_eq!(fields[1].1, Value::I32(1));
    assert_eq!(fields[2].1, Value::String("level1-01".into()));
    assert_eq!(fields[3].1, Value::String("1-01".into()));
    assert_eq!(fields[4].1, Value::Bool(true));
    assert!(entry("external-map-not-in-the-campaign").is_none());
}
