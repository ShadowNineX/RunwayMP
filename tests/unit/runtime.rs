use super::{DeferredEvent, busy_suppression, deferred_event};
#[test]
fn allowed_reentrant_reset_is_delivered_without_retaining_a_world_object() {
    let flags = 1 | 8;
    let suppress = busy_suppression("GameModeSinglePlayer_C", "LevelReset", flags);
    assert!(!suppress);
    assert!(matches!(
        deferred_event("GameModeSinglePlayer_C", "LevelReset", suppress),
        Some(DeferredEvent::NativeReset)
    ));
    assert!(deferred_event("Other_C", "LevelReset", false).is_none());
    assert!(matches!(
        deferred_event("GameModeSinglePlayer_C", "LevelReset", true),
        Some(DeferredEvent::RetryOrDeath)
    ));
    assert!(matches!(
        deferred_event("GameModeSinglePlayer_C", "playerMapFinish", true),
        Some(DeferredEvent::Finish)
    ));
    assert!(matches!(
        deferred_event(
            "PC_MainMenu_C",
            "InpActEvt_pause_K2Node_InputActionEvent_1",
            true
        ),
        Some(DeferredEvent::RaceMenu)
    ));
    assert!(deferred_event("leaderboardManager_C", "submitMapFinishTime", true).is_none());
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
    assert!(!busy_suppression("OtherGameMode_C", "LevelReset", 1));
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
