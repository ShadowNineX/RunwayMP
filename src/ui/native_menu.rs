use std::collections::{HashMap, HashSet};

use super::room_or_party_code;

/// A screen rendered by the native UMG shell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Screen {
    #[default]
    Browser,
    Lobby,
    Racing,
    Results,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Rules {
    #[default]
    Retry,
    OneLife,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionKind {
    OpenMultiplayer,
    CloseMultiplayer,
    Refresh,
    QuickPlay,
    CancelQueue,
    CreateRoom,
    JoinRoom,
    JoinCode,
    CreateParty,
    JoinParty,
    LeaveParty,
    LeaveRoom,
    LeaveMatch,
    Retry,
    SetReady,
    StartMatch,
    SelectMap,
    RandomMap,
    SuggestMap,
    VoteMap,
    SetMode,
    PreviousPage,
    NextPage,
    TogglePrivacy,
    SetPartyReady,
    ToggleRaceMenu,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Action {
    pub kind: ActionKind,
    pub value: String,
    pub rules: Rules,
}

impl Action {
    pub fn new(kind: ActionKind) -> Self {
        Self {
            kind,
            value: String::new(),
            rules: Rules::Retry,
        }
    }

    pub fn value(kind: ActionKind, value: impl Into<String>) -> Self {
        Self {
            kind,
            value: value.into(),
            rules: Rules::Retry,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub map: String,
    pub mode: String,
    pub phase: String,
    pub players: u32,
    pub max_players: u32,
    pub ping: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Map {
    /// Stable `id@revision` key; this is not a player-facing label.
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Party {
    pub active: bool,
    pub leader: bool,
    pub ready: bool,
    pub code: String,
    pub members: u32,
    pub max_members: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lobby {
    pub active: bool,
    pub owner: bool,
    pub ready: bool,
    pub can_start: bool,
    pub private_room: bool,
    pub editable: bool,
    pub id: String,
    pub name: String,
    pub map_id: String,
    pub rules: Rules,
    pub players: u32,
    pub max_players: u32,
}

impl Default for Lobby {
    fn default() -> Self {
        Self {
            active: false,
            owner: false,
            ready: false,
            can_start: false,
            private_room: false,
            editable: false,
            id: String::new(),
            name: String::new(),
            map_id: String::new(),
            rules: Rules::Retry,
            players: 0,
            max_players: 8,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct View {
    pub open: bool,
    pub queued: bool,
    pub race_menu_open: bool,
    pub screen: Screen,
    pub refresh_available: bool,
    pub quick_play_available: bool,
    pub create_room_available: bool,
    pub join_code_available: bool,
    pub party_available: bool,
    pub actions_available: bool,
    pub join_code: String,
    pub status: String,
    pub error: String,
    pub name: String,
    pub rooms: Vec<Room>,
    pub maps: Vec<Map>,
    pub party: Party,
    pub lobby: Lobby,
}

/// UMG-independent screen description.  Rendering code converts this into
/// real UMG widgets; keeping it separate makes paging and click behaviour
/// testable without a live game process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Row {
    Info(String),
    Heading(String),
    Button {
        label: String,
        action: Action,
        enabled: bool,
    },
    CodeEntry {
        value: String,
        enabled: bool,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Layout {
    pub title: String,
    pub subtitle: String,
    pub actions: Vec<Row>,
    pub details: Vec<Row>,
    pub footer: Option<Row>,
    pub compact_hud: bool,
}

/// Maintains UI-local state and maps reflected UButton events to actions.
/// Handles are opaque bridge IDs; no Unreal memory is dereferenced by Rust.
#[derive(Debug, Default)]
pub struct NativeMenu {
    view: View,
    actions: Vec<Action>,
    button_actions: HashMap<u64, Action>,
    seen_clicks: HashSet<u64>,
    page: usize,
    join_code: String,
    was_open: bool,
    dirty: bool,
}

impl NativeMenu {
    pub const PAGE_SIZE: usize = 3;

    pub fn new() -> Self {
        Self {
            dirty: true,
            ..Self::default()
        }
    }

    pub fn update(&mut self, view: View) {
        // The bridge can see both a native hook and ProcessEvent for one
        // physical click.  A binding is allowed once per game-thread update.
        self.seen_clicks.clear();
        let screen_changed = self.view.screen != view.screen;
        if screen_changed {
            self.page = 0;
        }
        if !view.join_code.is_empty() {
            self.join_code = room_or_party_code(&view.join_code);
        }
        self.dirty |= self.view != view;
        self.was_open = view.open;
        self.view = view;
    }

    pub fn view(&self) -> &View {
        &self.view
    }
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }
    pub fn page(&self) -> usize {
        self.page
    }
    pub fn join_code(&self) -> &str {
        &self.join_code
    }
    pub fn set_join_code(&mut self, value: impl AsRef<str>) {
        self.join_code = room_or_party_code(value.as_ref());
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub fn request_toggle_race_menu(&mut self) {
        if self.view.open && self.view.screen == Screen::Racing {
            self.queue(Action::new(ActionKind::ToggleRaceMenu));
        }
    }

    pub fn close(&mut self) {
        if self.was_open {
            self.queue(Action::new(ActionKind::CloseMultiplayer));
        }
        self.was_open = false;
        self.button_actions.clear();
        self.dirty = true;
    }

    pub fn shutdown(&mut self) {
        self.button_actions.clear();
        self.actions.clear();
        self.seen_clicks.clear();
        self.was_open = false;
        self.dirty = true;
    }

    /// Associates a bridge object with a queued menu action.  The renderer
    /// calls this after creating each actionable UButton.
    pub fn bind_button(&mut self, object: u64, action: Action, enabled: bool) {
        if object != 0 {
            if enabled {
                self.button_actions.insert(object, action);
            } else {
                self.button_actions.remove(&object);
            }
        }
    }

    pub fn clear_button_bindings(&mut self) {
        self.button_actions.clear();
    }

    /// Called synchronously from the generic bridge event hook.  It consumes
    /// only button events owned by this menu, so native controls retain their
    /// original delegates and behaviour.
    pub fn on_event(&mut self, object: u64, name: &str) -> bool {
        let clicked =
            matches!(name, "OnClicked" | "Clicked") || name.contains("OnButtonPressedEvent");
        if !clicked && name != "OnReleased" {
            return false;
        }
        let Some(action) = self.button_actions.get(&object).cloned() else {
            return false;
        };
        if matches!(name, "OnReleased") {
            return true;
        }
        if !self.seen_clicks.insert(object) {
            return true;
        }
        self.activate(action);
        true
    }

    pub fn layout(&mut self) -> Layout {
        let hud = self.view.screen == Screen::Racing && !self.view.race_menu_open;
        if hud {
            return Layout {
                compact_hud: true,
                details: vec![Row::Info(self.view.status.clone())],
                ..Layout::default()
            };
        }
        let mut layout = Layout {
            title: match self.view.screen {
                Screen::Browser => "MULTIPLAYER",
                Screen::Lobby => "CUSTOM LOBBY",
                Screen::Racing => "RACE MENU",
                Screen::Results => "RACE RESULTS",
            }
            .into(),
            subtitle: if self.view.name.is_empty() {
                "Runway MP".into()
            } else {
                format!("Runway MP  /  {}", self.view.name)
            },
            ..Layout::default()
        };
        match self.view.screen {
            Screen::Browser => self.browser_layout(&mut layout),
            Screen::Lobby => self.lobby_layout(&mut layout),
            Screen::Results => self.results_layout(&mut layout),
            Screen::Racing => {
                layout.details.push(Row::Info("Race in progress".into()));
                layout.actions.push(button(
                    "Resume race",
                    Action::new(ActionKind::ToggleRaceMenu),
                    true,
                ));
            }
        }
        layout
            .details
            .push(Row::Info(if self.view.error.is_empty() {
                self.view.status.clone()
            } else {
                format!("Error: {}", self.view.error)
            }));
        layout.footer = Some(match self.view.screen {
            Screen::Browser => button(
                "Back to Neodash",
                Action::new(ActionKind::CloseMultiplayer),
                true,
            ),
            Screen::Racing => button(
                "Leave multiplayer",
                Action::new(ActionKind::LeaveMatch),
                true,
            ),
            _ => button(
                "Leave lobby",
                Action::new(ActionKind::LeaveRoom),
                self.view.actions_available,
            ),
        });
        layout
    }

    fn browser_layout(&mut self, layout: &mut Layout) {
        layout.actions.push(Row::Heading("PLAY".into()));
        layout.actions.push(button(
            if self.view.queued {
                "Cancel quick play"
            } else {
                "Quick play"
            },
            Action::new(if self.view.queued {
                ActionKind::CancelQueue
            } else {
                ActionKind::QuickPlay
            }),
            self.view.queued || self.view.quick_play_available,
        ));
        layout.actions.push(button(
            "Create lobby",
            Action::new(ActionKind::CreateRoom),
            self.view.create_room_available,
        ));
        layout.actions.push(button(
            "Refresh servers",
            Action::new(ActionKind::Refresh),
            self.view.refresh_available,
        ));
        layout.actions.push(Row::Heading("PARTY".into()));
        if self.view.party.active {
            layout.actions.push(Row::Info(format!(
                "Code: {}  |  {}/{}",
                self.view.party.code, self.view.party.members, self.view.party.max_members
            )));
            layout.actions.push(button(
                if self.view.party.ready {
                    "Unready party"
                } else {
                    "Ready party"
                },
                Action::new(ActionKind::SetPartyReady),
                self.view.party_available,
            ));
            layout.actions.push(button(
                "Leave party",
                Action::new(ActionKind::LeaveParty),
                self.view.party_available,
            ));
        } else {
            layout.actions.push(button(
                "Create party",
                Action::new(ActionKind::CreateParty),
                self.view.party_available,
            ));
        }
        layout.details.push(Row::Heading("SERVERS".into()));
        let rooms = self
            .view
            .rooms
            .iter()
            .take(512)
            .cloned()
            .collect::<Vec<_>>();
        let (range, pages) = self.page_for(rooms.len());
        if rooms.is_empty() {
            layout
                .details
                .push(Row::Info("No public lobbies found.".into()));
        }
        for room in &rooms[range] {
            layout.details.push(Row::Info(format!(
                "{}  |  {}/{}",
                room.name, room.players, room.max_players
            )));
            layout.details.push(Row::Info(format!(
                "{}  /  {}  /  {}",
                room.map, room.mode, room.phase
            )));
            layout.details.push(button(
                "Join lobby",
                Action::value(ActionKind::JoinRoom, room.id.clone()),
                self.view.join_code_available
                    && !room.id.is_empty()
                    && room.max_players != 0
                    && room.players < room.max_players,
            ));
        }
        self.add_paging(layout, pages);
        layout.details.push(Row::Heading("JOIN WITH A CODE".into()));
        layout.details.push(Row::CodeEntry {
            value: self.join_code.clone(),
            enabled: self.view.join_code_available,
        });
        layout.details.push(button(
            "Join room",
            Action::new(ActionKind::JoinCode),
            self.view.join_code_available,
        ));
        layout.details.push(button(
            "Join party",
            Action::new(ActionKind::JoinParty),
            self.view.join_code_available,
        ));
    }

    fn lobby_layout(&mut self, layout: &mut Layout) {
        let lobby = self.view.lobby.clone();
        layout.actions.push(Row::Heading("RACE CONTROLS".into()));
        layout.actions.push(button(
            if lobby.ready { "Unready" } else { "Ready" },
            Action::new(ActionKind::SetReady),
            self.view.actions_available && lobby.editable,
        ));
        layout.actions.push(button(
            "Start match",
            Action::new(ActionKind::StartMatch),
            self.view.actions_available && lobby.owner && lobby.can_start,
        ));
        if lobby.owner {
            let next = if lobby.rules == Rules::Retry {
                Rules::OneLife
            } else {
                Rules::Retry
            };
            layout.actions.push(button(
                format!("Mode: {}", rules_label(lobby.rules)),
                Action {
                    kind: ActionKind::SetMode,
                    value: String::new(),
                    rules: next,
                },
                self.view.actions_available && lobby.editable,
            ));
            layout.actions.push(button(
                if lobby.private_room {
                    "Make public"
                } else {
                    "Make private"
                },
                Action::new(ActionKind::TogglePrivacy),
                self.view.actions_available && lobby.editable,
            ));
        }
        if !self.view.error.is_empty() {
            layout.actions.push(button(
                "Retry connection / content",
                Action::new(ActionKind::Refresh),
                self.view.refresh_available,
            ));
        }
        layout.details.push(Row::Info(lobby.name.clone()));
        layout.details.push(Row::Info(format!(
            "{}/{} players  |  {}  |  {}",
            lobby.players,
            lobby.max_players,
            if lobby.private_room {
                "Private"
            } else {
                "Public"
            },
            rules_label(lobby.rules)
        )));
        if !self.view.join_code.is_empty() {
            layout
                .details
                .push(Row::Info(format!("Join code: {}", self.view.join_code)));
        }
        layout.details.push(Row::Heading("MAP PICKER".into()));
        let map_count = self.view.maps.len();
        let (range, pages) = self.page_for(map_count);
        let maps = &self.view.maps;
        let alternative = maps
            .iter()
            .any(|map| !map.id.is_empty() && map.id != lobby.map_id);
        if lobby.owner {
            layout.details.push(button(
                "Random map",
                Action::new(ActionKind::RandomMap),
                self.view.actions_available && lobby.editable && alternative,
            ));
        }
        layout.details.push(Row::Info(if maps.is_empty() {
            "No maps are configured on this server.".into()
        } else if !alternative {
            "Only one map is configured on this server.".into()
        } else {
            format!(
                "{} maps available. Pick one below or choose Random map.",
                maps.len()
            )
        }));
        for map in &maps[range] {
            let selected = map.id == lobby.map_id;
            layout.details.push(Row::Info(format!(
                "{}{}",
                map.name,
                if selected { "  (selected)" } else { "" }
            )));
            if !selected && lobby.owner {
                layout.details.push(button(
                    "Select map",
                    Action::value(ActionKind::SelectMap, map.id.clone()),
                    self.view.actions_available && lobby.editable && !map.id.is_empty(),
                ));
            }
        }
        self.add_paging(layout, pages);
    }

    fn results_layout(&mut self, layout: &mut Layout) {
        layout
            .details
            .push(Row::Info("Vote for the next map".into()));
        let map_count = self.view.maps.len();
        let (range, pages) = self.page_for(map_count);
        let maps = &self.view.maps;
        for map in &maps[range] {
            layout.details.push(Row::Info(map.name.clone()));
            layout.details.push(button(
                "Vote for map",
                Action::value(ActionKind::VoteMap, map.id.clone()),
                !map.id.is_empty(),
            ));
        }
        self.add_paging(layout, pages);
    }

    fn page_for(&mut self, count: usize) -> (std::ops::Range<usize>, usize) {
        let pages = count.div_ceil(Self::PAGE_SIZE).max(1);
        self.page = self.page.min(pages - 1);
        let begin = self.page * Self::PAGE_SIZE;
        (begin..(begin + Self::PAGE_SIZE).min(count), pages)
    }

    fn add_paging(&mut self, layout: &mut Layout, pages: usize) {
        if pages <= 1 {
            return;
        }
        layout
            .details
            .push(Row::Info(format!("Page {} of {}", self.page + 1, pages)));
        if self.page > 0 {
            layout.actions.push(button(
                "Previous page",
                Action::new(ActionKind::PreviousPage),
                true,
            ));
        }
        if self.page + 1 < pages {
            layout
                .actions
                .push(button("Next page", Action::new(ActionKind::NextPage), true));
        }
    }

    fn activate(&mut self, action: Action) {
        match action.kind {
            ActionKind::PreviousPage => {
                self.page = self.page.saturating_sub(1);
                self.dirty = true;
            }
            ActionKind::NextPage => {
                self.page = self.page.saturating_add(1);
                self.dirty = true;
            }
            ActionKind::JoinCode | ActionKind::JoinParty if self.join_code.is_empty() => {}
            ActionKind::JoinCode | ActionKind::JoinParty if action.value.is_empty() => {
                self.queue(Action {
                    value: self.join_code.clone(),
                    ..action
                })
            }
            _ => self.queue(action),
        }
    }

    fn queue(&mut self, action: Action) {
        self.actions.push(action);
    }
}

fn button(label: impl Into<String>, action: Action, enabled: bool) -> Row {
    Row::Button {
        label: label.into(),
        action,
        enabled,
    }
}

fn rules_label(rules: Rules) -> &'static str {
    match rules {
        Rules::Retry => "Retry",
        Rules::OneLife => "One life",
    }
}

#[cfg(test)]
#[path = "../../tests/unit/ui/native_menu.rs"]
mod tests;
