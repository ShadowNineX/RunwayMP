use super::*;

#[test]
fn race_clock_updates_the_status_without_rebuilding_the_panel() {
    let mut menu = NativeMenu::new();
    let mut view = View {
        open: true,
        screen: Screen::Racing,
        status: "Race 1.0 s".into(),
        ..View::default()
    };
    menu.update(view.clone());
    menu.clear_dirty();
    view.status = "Race 1.1 s".into();
    menu.update(view.clone());
    assert!(!menu.is_dirty());
    assert_eq!(menu.status_text(), "Race 1.1 s");
    view.screen = Screen::Results;
    menu.update(view);
    assert!(menu.is_dirty());
}

fn maps(count: usize) -> Vec<Map> {
    (0..count)
        .map(|index| Map {
            id: format!("map-{index}"),
            name: format!("Map {index}"),
        })
        .collect()
}

#[test]
fn map_grid_shows_six_tiles_per_page_and_resets_on_screen_change() {
    let mut menu = NativeMenu::new();
    let mut view = View {
        open: true,
        screen: Screen::Lobby,
        maps: maps(7),
        lobby: Lobby {
            owner: true,
            editable: true,
            ..Lobby::default()
        },
        ..View::default()
    };
    menu.update(view.clone());
    let layout = menu.layout();
    let tiles = map_grid(&layout);
    assert_eq!(tiles.len(), NativeMenu::MAP_GRID_PAGE_SIZE);
    assert_eq!(tiles[0].action.value, "map-0");
    assert_eq!(tiles[5].action.value, "map-5");
    menu.activate(Action::new(ActionKind::NextPage));
    assert_eq!(menu.page(), 1);
    let layout = menu.layout();
    assert_eq!(map_grid(&layout)[0].action.value, "map-6");
    view.screen = Screen::Results;
    menu.update(view);
    assert_eq!(menu.page(), 0);
}

#[test]
fn catalog_maps_past_512_remain_selectable_in_the_lobby_grid() {
    let mut menu = NativeMenu::new();
    let view = View {
        open: true,
        screen: Screen::Lobby,
        maps: maps(4681),
        lobby: Lobby {
            owner: true,
            editable: true,
            ..Lobby::default()
        },
        ..View::default()
    };
    for (index, expected) in [(512, "map-512"), (4680, "map-4680")] {
        menu.update(view.clone());
        menu.page = index / NativeMenu::MAP_GRID_PAGE_SIZE;
        let layout = menu.layout();
        assert!(
            map_grid(&layout)
                .iter()
                .any(|tile| tile.action.kind == ActionKind::SelectMap
                    && tile.action.value == expected)
        );
    }
}

#[test]
fn lobby_grid_marks_current_map_and_results_uses_only_server_ballot() {
    let mut menu = NativeMenu::new();
    let mut view = View {
        open: true,
        screen: Screen::Lobby,
        actions_available: true,
        maps: maps(3),
        lobby: Lobby {
            owner: true,
            editable: true,
            map_id: "map-1".into(),
            ..Lobby::default()
        },
        ..View::default()
    };
    menu.update(view.clone());
    let layout = menu.layout();
    let tiles = map_grid(&layout);
    assert!(tiles[1].label.ends_with("(selected)"));
    assert!(!tiles[1].enabled);
    assert_eq!(tiles[0].action.kind, ActionKind::SelectMap);
    assert!(tiles[0].enabled);
    assert_eq!(tiles[0].thumbnail_id, None);

    view.screen = Screen::Results;
    view.ballot = vec![
        MapVote {
            id: "ballot-a".into(),
            name: "Server ballot A".into(),
            votes: 2,
            selected: true,
        },
        MapVote {
            id: "ballot-b".into(),
            name: "Server ballot B".into(),
            votes: 1,
            selected: false,
        },
    ];
    menu.update(view);
    let layout = menu.layout();
    let tiles = map_grid(&layout);
    assert_eq!(tiles.len(), 2);
    assert_eq!(tiles[0].action.value, "ballot-a");
    assert!(tiles[0].label.contains("2 votes"));
    assert!(tiles[0].label.ends_with("(chosen)"));
    assert!(!tiles[0].enabled);
    assert_eq!(tiles[1].action.value, "ballot-b");
    assert!(tiles[1].label.contains("1 vote"));
    assert!(tiles[1].enabled);
    assert!(
        !tiles
            .iter()
            .any(|tile| tile.action.value.starts_with("map-"))
    );
}

#[test]
fn lobby_shows_the_selected_map_even_after_browsing_to_another_page() {
    let mut menu = NativeMenu::new();
    let mut view = View {
        open: true,
        screen: Screen::Lobby,
        join_code: "A12345".into(),
        maps: maps(18),
        lobby: Lobby {
            map_id: "map-13".into(),
            map_name: "Lucky Thirteen".into(),
            ..Lobby::default()
        },
        ..View::default()
    };
    menu.update(view.clone());
    assert_eq!(menu.page(), 2);
    menu.activate(Action::new(ActionKind::PreviousPage));
    menu.activate(Action::new(ActionKind::PreviousPage));
    menu.update(view.clone());
    assert_eq!(menu.page(), 0);
    assert!(
        menu.layout()
            .subtitle
            .contains("Selected map  Lucky Thirteen")
    );
    assert!(
        !map_grid(&menu.layout())
            .iter()
            .any(|tile| tile.label.ends_with("(selected)"))
    );

    view.lobby.map_id = "map-9".into();
    view.lobby.map_name = "Map Nine".into();
    menu.update(view);
    assert_eq!(menu.page(), 1);
    assert!(menu.layout().subtitle.contains("Selected map  Map Nine"));
    assert!(
        map_grid(&menu.layout())
            .iter()
            .any(|tile| tile.label.ends_with("(selected)"))
    );
}

#[test]
fn built_in_campaign_tiles_request_only_their_native_thumbnail_identity() {
    assert_eq!(
        campaign_thumbnail_id("level1-01@immutable"),
        Some("level1-01".into())
    );
    assert_eq!(campaign_thumbnail_id("remote-map@immutable"), None);
    assert_eq!(campaign_thumbnail_id("level1-01"), None);
}

fn map_grid(layout: &Layout) -> &[MapTile] {
    layout
        .details
        .iter()
        .find_map(|row| match row {
            Row::MapGrid(tiles) => Some(tiles.as_slice()),
            _ => None,
        })
        .expect("map grid")
}

#[test]
fn owned_click_queues_once_and_preserves_code_field() {
    let mut menu = NativeMenu::new();
    menu.set_join_code("ab_12");
    menu.bind_button(77, Action::new(ActionKind::JoinCode), true);
    assert!(menu.on_event(77, "OnClicked"));
    assert!(!menu.on_event(78, "OnClicked"));
    assert_eq!(
        menu.take_actions(),
        vec![Action::value(ActionKind::JoinCode, "ab_12")]
    );
}

#[test]
fn disabled_actions_cannot_dispatch_even_if_a_native_delegate_arrives() {
    let mut menu = NativeMenu::new();
    let action = Action::new(ActionKind::StartMatch);
    // Rebinding the same widget as disabled must revoke its previous action.
    menu.bind_button(77, action.clone(), true);
    menu.bind_button(77, action.clone(), false);
    for event in ["OnClicked", "Clicked", "OnButtonPressedEvent", "OnReleased"] {
        assert!(!menu.on_event(77, event));
    }
    assert!(menu.take_actions().is_empty());
    menu.bind_button(78, action.clone(), true);
    assert!(menu.on_event(78, "OnClicked"));
    assert_eq!(menu.take_actions(), vec![action]);
}

#[test]
fn only_the_lobby_owner_sees_the_start_match_control() {
    let mut menu = NativeMenu::new();
    let mut view = View {
        open: true,
        screen: Screen::Lobby,
        actions_available: true,
        lobby: Lobby {
            active: true,
            owner: false,
            editable: true,
            can_start: true,
            ..Lobby::default()
        },
        ..View::default()
    };
    menu.update(view.clone());
    let guest_layout = menu.layout();
    assert!(!has_action(&guest_layout, ActionKind::StartMatch));
    assert!(!has_action(&guest_layout, ActionKind::SetReady));
    assert!(guest_layout.actions.iter().any(|row| matches!(
        row,
        Row::Info(message) if message == "Host starts the race."
    )));

    view.lobby.owner = true;
    menu.update(view);
    let host_layout = menu.layout();
    assert!(has_action(&host_layout, ActionKind::StartMatch));
    assert!(!has_action(&host_layout, ActionKind::SetReady));
}

#[test]
fn lobby_roster_keeps_readiness_and_connection_state_in_the_controls_column() {
    let mut menu = NativeMenu::new();
    menu.update(View {
        open: true,
        screen: Screen::Lobby,
        lobby: Lobby {
            active: true,
            rules: Rules::OneLife,
            players: 3,
            max_players: 8,
            members: vec![
                LobbyMember {
                    display_name: "Host Pilot".into(),
                    host: true,
                    local: false,
                    ready: true,
                    admitted: true,
                },
                LobbyMember {
                    display_name: "You".into(),
                    local: true,
                    ready: false,
                    admitted: true,
                    ..LobbyMember::default()
                },
                LobbyMember {
                    display_name: "Joining Racer".into(),
                    admitted: false,
                    ..LobbyMember::default()
                },
            ],
            ..Lobby::default()
        },
        ..View::default()
    });

    let layout = menu.layout();
    assert!(
        layout
            .actions
            .iter()
            .any(|row| matches!(row, Row::Heading(label) if label == "PLAYERS  3/8"))
    );
    assert!(layout.actions.iter().any(|row| matches!(
        row,
        Row::Player(label) if label == "Host Pilot  [Host]  ·  Ready"
    )));
    assert!(layout.actions.iter().any(|row| matches!(
        row,
        Row::Player(label) if label == "You  [You]  ·  Not ready"
    )));
    assert!(layout.actions.iter().any(|row| matches!(
        row,
        Row::Player(label) if label == "Joining Racer  ·  Connecting…"
    )));
    assert!(
        layout
            .details
            .iter()
            .any(|row| matches!(row, Row::Heading(label) if label == "MAP PICKER"))
    );
}

#[test]
fn host_lobby_places_roster_before_race_controls_and_match_settings() {
    let mut menu = NativeMenu::new();
    menu.update(View {
        open: true,
        screen: Screen::Lobby,
        actions_available: true,
        lobby: Lobby {
            active: true,
            rules: Rules::OneLife,
            owner: true,
            editable: true,
            players: 1,
            max_players: 8,
            members: vec![LobbyMember {
                display_name: "Host Pilot".into(),
                host: true,
                ready: true,
                admitted: true,
                ..LobbyMember::default()
            }],
            ..Lobby::default()
        },
        ..View::default()
    });

    let actions = &menu.layout().actions;
    let roster = row_index(actions, |row| {
        matches!(
            row,
            Row::Heading(label) if label == "PLAYERS  1/8"
        )
    });
    let controls = row_index(actions, |row| {
        matches!(
            row,
            Row::Heading(label) if label == "RACE CONTROLS"
        )
    });
    let ready = row_index(actions, |row| {
        matches!(
            row,
            Row::Button { action, .. } if action.kind == ActionKind::SetReady
        )
    });
    let start = row_index(actions, |row| {
        matches!(
            row,
            Row::Button { action, .. } if action.kind == ActionKind::StartMatch
        )
    });
    let settings = row_index(actions, |row| {
        matches!(
            row,
            Row::Heading(label) if label == "MATCH SETTINGS"
        )
    });
    assert!(roster < controls && controls < ready && ready < start && start < settings);
}

#[test]
fn host_can_cycle_the_custom_round_limit() {
    let mut menu = NativeMenu::new();
    menu.update(View {
        open: true,
        screen: Screen::Lobby,
        actions_available: true,
        lobby: Lobby {
            active: true,
            owner: true,
            editable: true,
            round_limit_minutes: 3,
            ..Lobby::default()
        },
        ..View::default()
    });

    assert!(menu.layout().actions.iter().any(|row| matches!(
        row,
        Row::Button { label, action, enabled }
            if label == "Round limit: 3 min"
                && action.kind == ActionKind::ToggleRoundLimit
                && *enabled
    )));
}

fn has_action(layout: &Layout, expected: ActionKind) -> bool {
    layout.actions.iter().any(|row| {
        matches!(
            row,
            Row::Button { action, .. } if action.kind == expected
        )
    })
}

fn row_index(rows: &[Row], matches: impl Fn(&Row) -> bool) -> usize {
    rows.iter().position(matches).expect("expected lobby row")
}
