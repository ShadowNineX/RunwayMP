use super::{DeferredEvent, Object, busy_suppression, deferred_event};
#[test]
fn allowed_reentrant_reset_is_delivered_without_retaining_a_world_object() {
    let flags = 1 | 8;
    let suppress = busy_suppression("GameModeSinglePlayer_C", "LevelReset", flags);
    assert!(!suppress);
    assert!(matches!(
        deferred_event(Object(1), "GameModeSinglePlayer_C", "LevelReset", suppress),
        Some(DeferredEvent::NativeReset)
    ));
    // Neodash opens its own menu. The managed world policy handles pausing.
    assert!(!busy_suppression(
        "PC_MainMenu_C",
        "InpActEvt_pause_K2Node_InputActionEvent_1",
        1
    ));
    assert!(deferred_event(Object(1), "Other_C", "LevelReset", false).is_none());
    assert!(deferred_event(Object(1), "GameModeSinglePlayer_C", "LevelReset", true).is_none());
    assert!(matches!(
        deferred_event(Object(1), "GameModeSinglePlayer_C", "playerMapFinish", true),
        Some(DeferredEvent::Finish(Object(1)))
    ));
    assert!(
        deferred_event(
            Object(1),
            "PC_MainMenu_C",
            "InpActEvt_pause_K2Node_InputActionEvent_1",
            false
        )
        .is_none()
    );
    assert!(
        deferred_event(
            Object(1),
            "leaderboardManager_C",
            "submitMapFinishTime",
            true
        )
        .is_none()
    );
}
#[test]
fn loading_reset_is_allowed_but_managed_finish_is_suppressed() {
    assert!(busy_suppression("GameModeSinglePlayer_C", "LevelReset", 1));
    assert!(!busy_suppression(
        "GameModeSinglePlayer_C",
        "LevelReset",
        1 | 8
    ));
    assert!(busy_suppression(
        "GameModeSinglePlayer_C",
        "playerMapFinish",
        1 | 8
    ));
    assert!(busy_suppression("newCar_C", "reachedFinishLine", 1));
    assert!(!busy_suppression("newCar_C", "reachedFinishLine", 0));
    assert!(matches!(
        deferred_event(Object(42), "newCar_C", "reachedFinishLine", true),
        Some(DeferredEvent::Finish(Object(42)))
    ));
    assert!(!busy_suppression("OtherGameMode_C", "LevelReset", 1));
}

#[test]
fn a_reentrant_deleter_check_waits_for_its_managed_pawn_to_be_validated() {
    assert!(busy_suppression("newCar_C", "handleDeleter", 1 | 8));
    assert!(!busy_suppression("newCar_C", "handleDeleter", 0));
    assert!(!busy_suppression("ghostCar_C", "handleDeleter", 1));
    assert!(!busy_suppression("newCar_C", "Death", 1));
}

#[test]
fn restart_inputs_are_deferred_only_during_a_managed_race() {
    for (class, name) in [
        (
            "PC_MainMenu_C",
            "InpActEvt_restartLevel_K2Node_InputActionEvent_4",
        ),
        (
            "newCar_C",
            "InpActEvt_restartLevel_K2Node_InputActionEvent_7",
        ),
    ] {
        assert!(!busy_suppression(class, name, 1));
        assert!(busy_suppression(class, name, 1 | 4));
        assert!(matches!(
            deferred_event(Object(1), class, name, true),
            Some(DeferredEvent::RestartInput)
        ));
    }
}

#[test]
fn camera_toggle_uses_native_binding_only_while_spectating() {
    let name = "InpActEvt_toggleSpectatorFreeLook_K2Node_InputActionEvent_0";
    let class = "PC_MainMenu_C";
    assert!(!busy_suppression(class, name, 1 | 4));
    assert!(busy_suppression(
        class,
        name,
        super::SPECTATOR_CAMERA_EVENT_POLICY
    ));
    assert!(matches!(
        deferred_event(Object(1), class, name, true),
        Some(DeferredEvent::SpectatorCameraInput)
    ));
    assert!(deferred_event(Object(1), class, name, false).is_none());
}
#[test]
fn leaderboard_taint_survives_disconnect_without_blocking_other_objects() {
    assert!(busy_suppression(
        "leaderboardManager_C",
        "submitMapFinishTime",
        2
    ));
    assert!(!busy_suppression(
        "leaderboardManager_C",
        "submitMapFinishTime",
        0
    ));
    assert!(!busy_suppression("other_C", "submitMapFinishTime", 2));
}
