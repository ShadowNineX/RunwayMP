use super::{
    accepts_main_menu, needs_game_only_without_native_snapshot, panel_viewport_size,
    shifted_menu_translation,
};

#[test]
fn additional_native_row_preserves_x_and_moves_stack_by_banner_advance() {
    assert_eq!(
        shifted_menu_translation([1.0, 1.0], 300.0),
        Some([1.0, -199.0])
    );
    assert_eq!(
        shifted_menu_translation([25.0, 10.0], 200.0),
        Some([25.0, -90.0])
    );
    assert_eq!(
        shifted_menu_translation([0.0, 0.0], 100.0),
        Some([0.0, 0.0])
    );
    assert_eq!(shifted_menu_translation([0.0, 0.0], 0.0), None);
    assert_eq!(shifted_menu_translation([f32::NAN, 0.0], 300.0), None);
    assert_eq!(shifted_menu_translation([0.0, 0.0], f32::INFINITY), None);
}

#[test]
fn active_hud_menu_does_not_require_top_level_viewport_membership() {
    assert!(accepts_main_menu(true, true, true, Some(false)));
    assert!(accepts_main_menu(true, true, true, None));
    assert!(!accepts_main_menu(false, true, true, Some(true)));
    assert!(!accepts_main_menu(true, false, true, Some(true)));
}

#[test]
fn detached_menu_candidates_cannot_replace_the_active_menu() {
    assert!(!accepts_main_menu(true, true, false, Some(false)));
    assert!(!accepts_main_menu(true, true, false, None));
    assert!(accepts_main_menu(true, true, false, Some(true)));
}

#[test]
fn only_interactive_overlay_without_native_menu_returns_to_game() {
    assert!(needs_game_only_without_native_snapshot(false, true));
    assert!(!needs_game_only_without_native_snapshot(false, false));
    assert!(!needs_game_only_without_native_snapshot(true, true));
}

#[test]
fn panel_viewport_size_matches_native_dpi_clamp() {
    assert_eq!(panel_viewport_size(None, None, false), [1704.0, 960.0]);
    assert_eq!(
        panel_viewport_size(Some([1200.0, 900.0]), Some(1.0), false),
        [1104.0, 804.0]
    );
    assert_eq!(
        panel_viewport_size(Some([300.0, 200.0]), Some(1.0), true),
        [204.0, 104.0]
    );
    // The game's DPI curve keeps the physical 640x360 and 1920x1080
    // presentations at the same logical size; don't shrink one twice.
    assert_eq!(
        panel_viewport_size(Some([640.0, 360.0]), Some(1.0 / 3.0), false),
        panel_viewport_size(Some([1920.0, 1080.0]), Some(1.0), false)
    );
}
