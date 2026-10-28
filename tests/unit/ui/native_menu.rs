use super::*;

fn maps(count: usize) -> Vec<Map> {
    (0..count)
        .map(|index| Map {
            id: format!("map-{index}"),
            name: format!("Map {index}"),
        })
        .collect()
}

#[test]
fn paging_never_makes_maps_unreachable_and_resets_on_screen_change() {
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
    let _ = menu.layout();
    menu.activate(Action::new(ActionKind::NextPage));
    menu.activate(Action::new(ActionKind::NextPage));
    assert_eq!(menu.page(), 2);
    let layout = menu.layout();
    assert!(
        layout
            .details
            .iter()
            .any(|row| matches!(row, Row::Info(text) if text == "Map 6"))
    );
    view.screen = Screen::Results;
    menu.update(view);
    assert_eq!(menu.page(), 0);
}

#[test]
fn catalog_maps_past_512_remain_selectable_and_voteable() {
    let mut menu = NativeMenu::new();
    let mut view = View {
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
        menu.page = index / NativeMenu::PAGE_SIZE;
        let layout = menu.layout();
        assert!(layout.details.iter().any(|row| matches!(row, Row::Button { action, .. } if action.kind == ActionKind::SelectMap && action.value == expected)));

        view.screen = Screen::Results;
        menu.update(view.clone());
        menu.page = index / NativeMenu::PAGE_SIZE;
        let layout = menu.layout();
        assert!(layout.details.iter().any(|row| matches!(row, Row::Button { action, .. } if action.kind == ActionKind::VoteMap && action.value == expected)));
        view.screen = Screen::Lobby;
    }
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
