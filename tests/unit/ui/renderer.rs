use super::{
    COMPACT_PANEL_HEIGHT, DISCOVERY_PERIOD, accepts_main_menu, campaign_thumbnail_path,
    main_menu_mutation_allowed, map_grid_coordinates, needs_game_only_without_native_snapshot,
    panel_viewport_size, render_retry_delay, shifted_menu_translation,
};

#[test]
fn campaign_thumbnail_uses_the_cooked_local_library_contract() {
    assert_eq!(
        super::CAMPAIGN_THUMBNAIL_LIBRARY,
        "/Script/Runway.Default__ScreenshotManagerLib"
    );
    assert_eq!(super::CAMPAIGN_THUMBNAIL_FUNCTION, "LoadThumbnail");
    assert_eq!(super::CAMPAIGN_THUMBNAIL_ARGUMENT, "filenamePath");
}

#[test]
fn panel_failure_retries_with_bounded_backoff_without_a_menu_close_action() {
    assert_eq!(render_retry_delay(0), DISCOVERY_PERIOD);
    assert_eq!(render_retry_delay(1), DISCOVERY_PERIOD * 2);
    assert_eq!(render_retry_delay(3), DISCOVERY_PERIOD * 8);
    assert_eq!(render_retry_delay(u8::MAX), DISCOVERY_PERIOD * 8);
}

#[test]
fn map_grid_uses_three_columns_and_two_rows_in_visual_order() {
    assert_eq!(map_grid_coordinates(0), (0, 0));
    assert_eq!(map_grid_coordinates(1), (0, 1));
    assert_eq!(map_grid_coordinates(2), (0, 2));
    assert_eq!(map_grid_coordinates(3), (1, 0));
    assert_eq!(map_grid_coordinates(5), (1, 2));
}

#[test]
fn campaign_thumbnails_use_the_native_project_png_path() {
    assert_eq!(
        campaign_thumbnail_path("../../../Runway/Content/", "FULLDRIFT").as_deref(),
        Some("../../../Runway/Content/external/thumbnails/FULLDRIFT.png"),
    );
    assert!(campaign_thumbnail_path("../../../Runway/Content/", "../FULLDRIFT").is_none());
    assert!(campaign_thumbnail_path("", "FULLDRIFT").is_none());
}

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
fn active_multiplayer_never_mutates_a_rebuilt_native_main_menu() {
    assert!(!main_menu_mutation_allowed(true));
    assert!(main_menu_mutation_allowed(false));
}

#[test]
fn panel_viewport_size_matches_native_dpi_clamp() {
    assert_eq!(
        panel_viewport_size(None, None, [1704.0, 960.0]),
        [1704.0, 960.0]
    );
    assert_eq!(
        panel_viewport_size(Some([1200.0, 900.0]), Some(1.0), [1704.0, 960.0]),
        [1104.0, 960.0 * (1104.0 / 1704.0)]
    );
    assert_eq!(
        panel_viewport_size(
            Some([300.0, 200.0]),
            Some(1.0),
            [1000.0, COMPACT_PANEL_HEIGHT]
        ),
        [204.0, COMPACT_PANEL_HEIGHT * (204.0 / 1000.0)]
    );
    assert_eq!(
        panel_viewport_size(None, None, [1000.0, COMPACT_PANEL_HEIGHT]),
        [1000.0, COMPACT_PANEL_HEIGHT]
    );
    // Equal logical viewport sizes scale equally. Small windows may be
    // below Neodash's first DPI curve key and need the extra fit above.
    assert_eq!(
        panel_viewport_size(Some([640.0, 360.0]), Some(1.0 / 3.0), [1704.0, 960.0]),
        panel_viewport_size(Some([1920.0, 1080.0]), Some(1.0), [1704.0, 960.0])
    );
}
