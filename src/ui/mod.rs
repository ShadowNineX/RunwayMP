//! Game-thread-only multiplayer user interface.
//!
//! The UI deliberately owns no HTTP or ENet state.  `MenuManager` publishes a
//! copied [`View`] and turns queued [`Action`]s into service/network requests.
//! Keeping that boundary here prevents worker results from ever touching UMG.

mod menu_manager;
#[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
pub(crate) use menu_manager::dev_tab_configured;
mod native_menu;
mod renderer;
mod text;

pub use menu_manager::MenuManager;
pub use native_menu::{
    Action, ActionKind, Lobby, LobbyMember, Map, MapVote, NativeMenu, Party, Room, Rules, Screen,
    View,
};
pub use renderer::NativeMenuRenderer;
pub use text::{banner_label, room_or_party_code};
