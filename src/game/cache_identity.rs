//! Read-only game-thread identity used to protect the native content cache.
use crate::unreal::{Arg, Object, find, find_first};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct NativeContentIdentity {
    controller: Object,
    last_lookup: Option<Instant>,
}

impl NativeContentIdentity {
    /// None means unknown/loading; an empty string means no mod-owned map is
    /// active. This deliberately observes the game even while ENet is offline.
    pub fn observe(&mut self) -> Option<String> {
        let now = Instant::now();
        if self
            .last_lookup
            .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(500))
        {
            self.last_lookup = Some(now);
            self.controller = find_first("PC_MainMenu_C");
            if !self.controller.valid() {
                self.controller = find_first("PlayerController");
            }
        }
        if !self.controller.valid() {
            return None;
        }
        let world = self.controller.world();
        if !world.valid() {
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
            || instance.world() != world
            || !mode.valid()
            || mode.world() != world
            || instance.get_bool("isLoadingLevel") != Some(false)
        {
            return None;
        }
        match mode.class_name().as_str() {
            "GM_MainMenu_C" => Some(String::new()),
            "GameModeSinglePlayer_C" => {
                let id = instance
                    .get_string("currentlLevelID.levelName_16_56B9FAFA4240C9D92AB904AE3B064569")?;
                if id.is_empty()
                    || id.len() > 96
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                {
                    return None;
                }
                Some(id)
            }
            _ => None,
        }
    }
}
