//! Built-in campaign identity from the cooked campaign widget. The server
//! supplies the immutable CSV hash; the game supplies the actual spawn pose.
use crate::unreal::Value;
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Inventory {
    campaigns: Vec<Entry>,
}

#[derive(Deserialize)]
pub(crate) struct Entry {
    native_id: String,
    display_name: String,
    x_index: i32,
    y_index: i32,
}

pub(crate) fn entry(id: &str) -> Option<&'static Entry> {
    static INVENTORY: OnceLock<Option<Inventory>> = OnceLock::new();
    INVENTORY
        .get_or_init(|| {
            serde_json::from_str(include_str!("../../config/campaign-identities.json")).ok()
        })
        .as_ref()?
        .campaigns
        .iter()
        .find(|entry| entry.native_id == id)
}

impl Entry {
    pub(crate) fn level_fields(&self) -> [(&'static str, Value); 5] {
        [
            (
                "Xindex_6_CE806A534EE0FEAD5A7A4290329126AD",
                Value::I32(self.x_index),
            ),
            (
                "Yindex_8_C88F97E841005BF83C1090BD282F35FE",
                Value::I32(self.y_index),
            ),
            (
                "levelName_16_56B9FAFA4240C9D92AB904AE3B064569",
                Value::String(self.native_id.clone()),
            ),
            (
                "levelDisplayName_19_23FB8975430762D7D162FE813CE1F78E",
                Value::String(self.display_name.clone()),
            ),
            (
                "isCampaign_21_0569ADA645858E66A4A1809CFF4A6F5A",
                Value::Bool(true),
            ),
        ]
    }
}

#[cfg(test)]
#[path = "../../tests/unit/game/campaign.rs"]
mod tests;
