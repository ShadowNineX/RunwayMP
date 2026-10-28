//! Reflection-only UMG renderer.
//!
//! This module contains every game-specific UMG spelling.  The C++ bridge is
//! intentionally limited to weak-object lookup, typed properties, and named
//! ProcessEvent calls.  No UE class layout is reproduced in Rust or C++.

use crate::unreal::{Arg, Object, Value, find, find_first, hook, new_object};

use super::native_menu::Row;
use super::{Action, NativeMenu, banner_label};

const DISCOVERY_PERIOD: u64 = 45;
const HIDDEN: u32 = 2;
const SELF_HIT_TEST_INVISIBLE: u32 = 4;
// Logical UMG units: Neodash's DPI curve maps a 640x360 window to 1920x1080.
const PANEL_WIDTH: f32 = 1704.0;
const PANEL_HEIGHT: f32 = 960.0;
const ACTION_WIDTH: f32 = 540.0;
const ACTION_HEIGHT: f32 = 100.0;
const DETAIL_WIDTH: f32 = 1068.0;

fn needs_game_only_without_native_snapshot(
    has_native_snapshot: bool,
    overlay_controls_input: bool,
) -> bool {
    !has_native_snapshot && overlay_controls_input
}

fn accepts_main_menu(
    has_layout: bool,
    has_settings: bool,
    active_hud_menu: bool,
    in_viewport: Option<bool>,
) -> bool {
    has_layout && has_settings && (active_hud_menu || in_viewport == Some(true))
}

fn main_menu_layout(menu: Object) -> Object {
    let layout = menu.get_object("VerticalBox_158");
    if layout.valid() {
        return layout;
    }
    // The live widget tree owns the settings banner even when a generated
    // designer-variable field is unbound. Resolve its actual containing panel.
    let parent = menu
        .get_object("settings")
        .call("GetParent", &[], "ReturnValue")
        .and_then(|value| value.object())
        .unwrap_or_default();
    if parent.valid() && parent.class_name().eq_ignore_ascii_case("VerticalBox") {
        parent
    } else {
        Object::default()
    }
}

fn shifted_menu_translation(original: [f32; 2], banner_height: f32) -> Option<[f32; 2]> {
    if !original.into_iter().all(f32::is_finite)
        || !banner_height.is_finite()
        || !(100.0..=4096.0).contains(&banner_height)
    {
        return None;
    }
    // Each native banner has -50 top/bottom slot padding. Move the stack by
    // one added row, in its own layout units, so DPI scaling remains native.
    Some([original[0], original[1] - (banner_height - 100.0)])
}

fn panel_viewport_size(viewport: Option<[f32; 2]>, scale: Option<f32>, compact: bool) -> [f32; 2] {
    let mut available: [f32; 2] = [
        if compact { 1000.0 } else { PANEL_WIDTH },
        if compact { 112.0 } else { PANEL_HEIGHT },
    ];
    match (viewport, scale) {
        (Some([width, height]), Some(scale))
            if width.is_finite()
                && height.is_finite()
                && scale.is_finite()
                && scale > 0.0
                && width > 0.0
                && height > 0.0 =>
        {
            available[0] = available[0].min((width / scale - 96.0).max(1.0));
            available[1] = available[1].min((height / scale - 96.0).max(1.0));
        }
        _ => {}
    }
    available
}

#[derive(Default)]
pub struct NativeMenuRenderer {
    tick: u64,
    menu: Object,
    main_layout: Object,
    main_layout_translation: Option<[f32; 2]>,
    template: Object,
    template_class: Object,
    owner: Object,
    main_button: Object,
    panel: Object,
    code_entry: Object,
    focus_target: Object,
    navigation_targets: Vec<Object>,
    native_visibility: Option<u32>,
    native_enabled: Option<bool>,
    native_cursor_visible: Option<bool>,
    overlay_controls_input: bool,
    diagnostic_stage: Option<&'static str>,
    discovery_snapshot: Option<String>,
}

impl NativeMenuRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run once per game tick.  This is deliberately the only method that
    /// discovers or mutates UObjects.
    pub fn update(&mut self, menu: &mut NativeMenu) {
        self.tick = self.tick.wrapping_add(1);
        if self.tick == 1 || self.tick.is_multiple_of(DISCOVERY_PERIOD) {
            self.discover(menu);
        }
        self.inject_main_button(menu);
        if !menu.view().open {
            self.clear_panel(menu);
            self.show_native_menu();
            return;
        }
        self.hide_native_menu();
        if menu.is_dirty() || !self.panel.valid() {
            if !self.render(menu) {
                self.clear_panel(menu);
                self.show_native_menu();
                menu.close();
                self.diagnostic("Multiplayer panel construction failed; restored native input.");
                return;
            }
            menu.clear_dirty();
        }
        if self.tick.is_multiple_of(DISCOVERY_PERIOD) && self.panel.valid() {
            self.set_panel_viewport(
                self.panel,
                menu.view().screen == super::Screen::Racing && !menu.view().race_menu_open,
            );
        }
    }

    /// Forwards generic bridge events.  Only handles created by this renderer
    /// are consumed.  Native Settings/other menu buttons continue normally.
    pub fn on_event(&mut self, menu: &mut NativeMenu, object: Object, name: &str) -> bool {
        if object == self.code_entry && matches!(name, "OnTextChanged" | "OnTextCommitted") {
            if let Some(text) = object
                .call("GetText", &[], "ReturnValue")
                .and_then(|value| value.string().map(str::to_owned))
            {
                menu.set_join_code(text);
            }
            return false;
        }
        if matches!(name, "OnClicked" | "Clicked") || name.contains("OnButtonPressedEvent") {
            self.sync_join_code(menu);
        }
        menu.on_event(object.0, name)
    }

    pub fn shutdown(&mut self, menu: &mut NativeMenu) {
        self.clear_panel(menu);
        self.show_native_menu();
        self.restore_main_layout();
        self.remove(self.main_button);
        self.main_button = Object::default();
        self.menu = Object::default();
        self.main_layout = Object::default();
        self.template = Object::default();
        self.template_class = Object::default();
        self.owner = Object::default();
        menu.shutdown();
    }

    fn discover(&mut self, native: &mut NativeMenu) {
        // These hooks are optional accelerators for cooked button delegates.
        // ProcessEvent delivery remains the fallback.  `NativeMenu` dedupes a
        // physical click when both paths fire in the same game-thread turn.
        let _ = hook(
            "customButton_C",
            "BndEvt__customButton_Button_165_K2Node_ComponentBoundEvent_1_OnButtonPressedEvent__DelegateSignature",
        );
        let hud = find_first("HUD_MainMenu_C");
        let active = hud.get_object("activeMenuWidget");
        let direct = find_first("mainMenuWidget_C");
        let snapshot = format!(
            "Menu discovery: HUD={}, active={} layout={} settings={} viewport={:?}; direct={} layout={} settings={} viewport={:?}.",
            hud.valid(),
            active.valid(),
            main_menu_layout(active).valid(),
            active.get_object("settings").valid(),
            active
                .call("IsInViewport", &[], "ReturnValue")
                .and_then(|value| value.boolean()),
            direct.valid(),
            main_menu_layout(direct).valid(),
            direct.get_object("settings").valid(),
            direct
                .call("IsInViewport", &[], "ReturnValue")
                .and_then(|value| value.boolean()),
        );
        if self.discovery_snapshot.as_ref() != Some(&snapshot) {
            crate::unreal::log(&snapshot);
            self.discovery_snapshot = Some(snapshot);
        }
        let candidate = if self.is_main_menu(active, true) {
            active
        } else {
            if self.is_main_menu(direct, false) {
                direct
            } else {
                Object::default()
            }
        };
        if !candidate.valid() {
            // The main-menu widget is intentionally absent during travel and
            // races.  Keep the cooked class/template for the race HUD, but
            // refresh its owning controller before constructing any widgets.
            let owner = find_first("PC_MainMenu_C");
            let owner = if owner.valid() {
                owner
            } else {
                find_first("PlayerController")
            };
            if owner.valid() {
                self.owner = owner;
            }
            return;
        }
        if candidate == self.menu {
            // The menu instance may survive a travel/controller transition.
            // Refresh the owning player instead of keeping a stale controller.
            let owner = candidate
                .call("GetOwningPlayer", &[], "ReturnValue")
                .and_then(|value| value.object())
                .unwrap_or_default();
            if owner.valid() {
                self.owner = owner;
            }
            return;
        }

        // Restore the old live menu before replacing its captured visibility
        // snapshot. A replacement must be hidden independently below.
        self.show_native_menu();
        self.restore_main_layout();
        native.clear_button_bindings();
        self.remove(self.panel);
        self.panel = Object::default();
        self.code_entry = Object::default();
        self.focus_target = Object::default();
        // A retained main-menu widget can be replaced during travel.  The
        // visibility/input snapshot belongs to the old instance and must not
        // suppress hiding or restoring the replacement.
        self.native_visibility = None;
        self.native_enabled = None;
        self.native_cursor_visible = None;
        self.overlay_controls_input = false;
        self.remove(self.main_button);
        self.menu = candidate;
        self.main_layout = main_menu_layout(candidate);
        // The exact lowercase spelling is a cooked Neodash property contract.
        self.template = candidate.get_object("settings");
        self.template_class = self.template.class();
        self.owner = candidate
            .call("GetOwningPlayer", &[], "ReturnValue")
            .and_then(|value| value.object())
            .unwrap_or_default();
        if !self.owner.valid() {
            self.owner = find_first("PC_MainMenu_C");
        }
        if !self.owner.valid() {
            self.owner = find_first("PlayerController");
        }
    }

    fn is_main_menu(&self, object: Object, active_hud_menu: bool) -> bool {
        object.valid()
            && accepts_main_menu(
                main_menu_layout(object).valid(),
                object.get_object("settings").valid(),
                active_hud_menu,
                object
                    .call("IsInViewport", &[], "ReturnValue")
                    .and_then(|value| value.boolean()),
            )
    }

    fn inject_main_button(&mut self, menu: &mut NativeMenu) {
        if self.main_button.valid() {
            return;
        }
        if !self.menu.valid() {
            self.diagnostic("Waiting for main-menu widget.");
            return;
        }
        if !self.template_class.valid() {
            self.diagnostic("Waiting for settings button template.");
            return;
        }
        let vertical = self.main_layout;
        let button = self.create_template_widget(self.menu);
        if !button.valid() {
            self.diagnostic("Could not create Multiplayer button widget.");
            return;
        }
        let _ = button.set("buttonText", Value::Text("MULTIPLAYER".into()));
        let slot = vertical
            .call(
                "AddChildToVerticalBox",
                &[Arg::object("Content", button)],
                "ReturnValue",
            )
            .and_then(|value| value.object())
            .unwrap_or_default();
        if !slot.valid() {
            self.diagnostic("Could not attach Multiplayer button to native menu.");
            self.remove(button);
            return;
        }
        // Native Neodash banners deliberately overlap.  Default slot padding
        // shifts all eight entries down by roughly 100 pixels.
        let _ = slot.invoke(
            "SetPadding",
            &[Arg::margin("InPadding", [0.0, -50.0, 0.0, -50.0])],
        );
        let label = button.get_object("displayedText");
        let _ = label.invoke("SetText", &[Arg::text("InText", "MULTIPLAYER")]);
        let _ = self.menu.invoke("ForceLayoutPrepass", &[]);
        let height = self
            .template
            .call("GetDesiredSize", &[], "ReturnValue")
            .and_then(|value| match value {
                Value::Vec2(size) => Some(size[1]),
                _ => None,
            });
        let original = vertical
            .get("RenderTransform.Translation")
            .and_then(|value| match value {
                Value::Vec2(translation) => Some(translation),
                _ => None,
            });
        if let (Some(original), Some(height)) = (original, height)
            && let Some(translation) = shifted_menu_translation(original, height)
            && vertical.invoke(
                "SetRenderTranslation",
                &[Arg::vec2("Translation", translation)],
            )
        {
            self.main_layout_translation = Some(original);
            crate::unreal::log(&format!(
                "Menu stack shifted by one native row (banner height {height})."
            ));
        }
        let input = button.get_object("Button_165");
        menu.bind_button(
            button.0,
            Action::new(super::ActionKind::OpenMultiplayer),
            true,
        );
        menu.bind_button(
            input.0,
            Action::new(super::ActionKind::OpenMultiplayer),
            true,
        );
        self.main_button = button;
        self.diagnostic("Multiplayer button attached.");
    }

    fn restore_main_layout(&mut self) {
        if let Some(original) = self.main_layout_translation.take() {
            let _ = self.main_layout.invoke(
                "SetRenderTranslation",
                &[Arg::vec2("Translation", original)],
            );
        }
    }

    fn diagnostic(&mut self, stage: &'static str) {
        if self.diagnostic_stage != Some(stage) {
            self.diagnostic_stage = Some(stage);
            crate::unreal::log(stage);
        }
    }

    fn hide_native_menu(&mut self) {
        if !self.menu.valid() || self.native_visibility.is_some() {
            return;
        }
        self.native_visibility = Some(
            self.menu
                .call("GetVisibility", &[], "ReturnValue")
                .and_then(|value| value.int())
                .map(|value| value as u32)
                .unwrap_or(0),
        );
        self.native_enabled = Some(
            self.menu
                .call("GetIsEnabled", &[], "ReturnValue")
                .and_then(|value| value.boolean())
                .unwrap_or(true),
        );
        self.native_cursor_visible = self.owner.get_bool("bShowMouseCursor");
        let _ = self
            .menu
            .invoke("SetIsEnabled", &[Arg::bool("bInIsEnabled", false)]);
        let _ = self.menu.invoke(
            "SetVisibility",
            &[Arg::new("InVisibility", Value::U32(HIDDEN))],
        );
    }

    fn show_native_menu(&mut self) {
        let Some(visibility) = self.native_visibility.take() else {
            // Race/results overlays have no surviving main-menu widget to
            // restore. If the panel owned GameAndUI, return control to the
            // vehicle instead of leaving its cursor and UI input active.
            if needs_game_only_without_native_snapshot(false, self.overlay_controls_input) {
                self.set_game_only();
                self.overlay_controls_input = false;
            }
            return;
        };
        let cursor_visible = self.native_cursor_visible.take().unwrap_or(true);
        let enabled = self.native_enabled.take();
        if self.menu.valid() {
            let _ = self.menu.invoke(
                "SetVisibility",
                &[Arg::new("InVisibility", Value::U32(visibility))],
            );
            if let Some(enabled) = enabled {
                let _ = self
                    .menu
                    .invoke("SetIsEnabled", &[Arg::bool("bInIsEnabled", enabled)]);
            }
            let input = self.main_button.get_object("Button_165");
            let focus = if input.valid() { input } else { self.menu };
            let _ = focus.invoke("SetKeyboardFocus", &[]);
            self.set_game_and_ui(focus, cursor_visible);
        }
        self.overlay_controls_input = false;
    }

    fn render(&mut self, menu: &mut NativeMenu) -> bool {
        self.clear_panel(menu);
        self.focus_target = Object::default();
        self.navigation_targets.clear();
        let context = if self.menu.valid() {
            self.menu
        } else {
            self.owner
        };
        let host = self.create_template_widget(context);
        // Keep the pending host reachable for uniform cleanup on any failed
        // reflected call. update() removes it and restores native input.
        self.panel = host;
        if !host.valid() {
            return false;
        }
        let tree = host.get_object("WidgetTree");
        if !tree.valid() {
            self.remove(host);
            return false;
        }
        let background = self.widget(tree, "/Script/UMG.Border");
        let layout_root = self.widget(tree, "/Script/UMG.VerticalBox");
        if !background.valid() || !layout_root.valid() {
            self.remove(host);
            return false;
        }
        let layout = menu.layout();
        let _ = background.invoke(
            "SetBrushColor",
            &[Arg::color("InBrushColor", [0.012, 0.035, 0.070, 0.97])],
        );
        let _ = background.invoke(
            "SetPadding",
            &[Arg::margin("InPadding", [32.0, 24.0, 32.0, 24.0])],
        );
        if !self.attach(background, layout_root, "SetContent").valid() {
            return false;
        }
        self.add_text(tree, layout_root, &layout.title, 56.0, PANEL_WIDTH - 64.0);
        if !layout.compact_hud {
            self.add_text(
                tree,
                layout_root,
                &layout.subtitle,
                28.0,
                PANEL_WIDTH - 64.0,
            );
        }
        if layout.compact_hud {
            for row in layout.details {
                if !self.add_row(menu, tree, layout_root, row, 936.0) {
                    return false;
                }
            }
        } else {
            let columns = self.widget(tree, "/Script/UMG.HorizontalBox");
            let actions = self.widget(tree, "/Script/UMG.VerticalBox");
            let details = self.widget(tree, "/Script/UMG.VerticalBox");
            let action_scroll = self.widget(tree, "/Script/UMG.ScrollBox");
            let detail_scroll = self.widget(tree, "/Script/UMG.ScrollBox");
            for scroll in [action_scroll, detail_scroll] {
                let _ = scroll.set("ScrollWhenFocusChanges", Value::U32(1)); // InstantScroll
                let _ = scroll.set("NavigationDestination", Value::U32(0)); // IntoView
                let _ = scroll.set("NavigationScrollPadding", Value::F32(16.0));
            }
            if !self.attach(action_scroll, actions, "AddChild").valid()
                || !self.attach(detail_scroll, details, "AddChild").valid()
            {
                return false;
            }
            let action_slot = self.attach(
                columns,
                self.sized(tree, action_scroll, ACTION_WIDTH, 0.0),
                "AddChildToHorizontalBox",
            );
            self.set_slot_padding(action_slot, [0.0, 0.0, 32.0, 0.0]);
            let detail_slot = self.attach(
                columns,
                self.sized(tree, detail_scroll, DETAIL_WIDTH, 0.0),
                "AddChildToHorizontalBox",
            );
            let columns_slot = self.attach(
                layout_root,
                self.sized(tree, columns, 0.0, 632.0),
                "AddChildToVerticalBox",
            );
            self.set_slot_padding(columns_slot, [0.0, 24.0, 0.0, 16.0]);
            if !action_slot.valid() || !detail_slot.valid() || !columns_slot.valid() {
                return false;
            }
            for row in layout.actions {
                if !self.add_row(menu, tree, actions, row, ACTION_WIDTH) {
                    return false;
                }
            }
            for row in layout.details {
                if !self.add_row(menu, tree, details, row, DETAIL_WIDTH - 24.0) {
                    return false;
                }
            }
            if let Some(row) = layout.footer
                && !self.add_row(menu, tree, layout_root, row, ACTION_WIDTH)
            {
                return false;
            }
        }
        let scale = self.widget(tree, "/Script/UMG.ScaleBox");
        let _ = scale.invoke("SetStretch", &[Arg::new("InStretch", Value::U32(2))]);
        let _ = scale.invoke(
            "SetStretchDirection",
            &[Arg::new("InStretchDirection", Value::U32(1))],
        );
        let scale_slot = self.attach(
            scale,
            self.sized(
                tree,
                background,
                if layout.compact_hud {
                    1000.0
                } else {
                    PANEL_WIDTH
                },
                if layout.compact_hud {
                    112.0
                } else {
                    PANEL_HEIGHT
                },
            ),
            "SetContent",
        );
        let retainer = host.get_object("RetainerBox_1");
        let _ = retainer.invoke_single("SetRenderShear", Value::Vec2([0.0, 0.0]));
        let _ = retainer.invoke_single("SetRetainRendering", Value::Bool(false));
        if !scale_slot.valid() || !self.attach(retainer, scale, "SetContent").valid() {
            return false;
        }
        let _ = host.set("bIsFocusable", Value::Bool(false));
        if layout.compact_hud {
            let _ = host.invoke(
                "SetVisibility",
                &[Arg::new(
                    "InVisibility",
                    Value::U32(SELF_HIT_TEST_INVISIBLE),
                )],
            );
        }
        if !host.invoke("AddToViewport", &[Arg::int("ZOrder", 9000)])
            || host
                .call("IsInViewport", &[], "ReturnValue")
                .and_then(|value| value.boolean())
                != Some(true)
        {
            return false;
        }
        self.set_panel_viewport(host, layout.compact_hud);
        self.panel = host;
        if layout.compact_hud {
            self.set_game_only();
            self.overlay_controls_input = false;
        } else {
            if !self.configure_navigation() {
                return false;
            }
            let focus = if self.focus_target.valid() {
                self.focus_target
            } else {
                host
            };
            let _ = focus.invoke("SetKeyboardFocus", &[]);
            self.set_game_and_ui(focus, true);
            self.overlay_controls_input = true;
        }
        true
    }

    fn add_row(
        &mut self,
        menu: &mut NativeMenu,
        tree: Object,
        parent: Object,
        row: Row,
        width: f32,
    ) -> bool {
        match row {
            Row::Info(value) => {
                let slot = self.add_text(tree, parent, &banner_label(&value, 240), 36.0, width);
                self.set_slot_padding(slot, [0.0, 0.0, 0.0, 12.0]);
                if !slot.valid() {
                    return false;
                }
            }
            Row::Heading(value) => {
                let slot = self.add_text(tree, parent, &value, 38.0, width);
                self.set_slot_padding(slot, [0.0, 24.0, 0.0, 12.0]);
                if !slot.valid() {
                    return false;
                }
            }
            Row::CodeEntry { value, enabled } => {
                let entry = self.widget(tree, "/Script/UMG.EditableTextBox");
                // EditableTextBox does not expose a reliable SetFont function
                // in this UE 4.26 build. Configure its reflected style before
                // Slate first consumes it.
                self.copy_template_font(entry);
                self.copy_template_code_entry_style(entry);
                let _ = entry.set("WidgetStyle.Font.Size", Value::I32(36));
                let _ = entry.set("Font.Size", Value::I32(36));
                let _ = entry.set("bIsFocusable", Value::Bool(true));
                if !entry.invoke("SetText", &[Arg::text("InText", value)]) {
                    return false;
                }
                let _ = entry.invoke("SetHintText", &[Arg::text("InText", "Room or party code")]);
                if !entry.invoke("SetIsEnabled", &[Arg::bool("bInIsEnabled", enabled)]) {
                    return false;
                }
                let slot = self.attach(
                    parent,
                    self.sized(tree, entry, ACTION_WIDTH, 84.0),
                    "AddChildToVerticalBox",
                );
                self.set_slot_padding(slot, [0.0, 0.0, 0.0, 12.0]);
                if !slot.valid() {
                    return false;
                }
                self.code_entry = entry;
                if enabled {
                    self.add_navigation_target(entry);
                }
            }
            Row::Button {
                label,
                action,
                enabled,
            } => {
                // Reuse the cooked customButton_C template. It already owns
                // the Blueprint pressed delegate that the bridge can hook;
                // raw UButton objects have no delegate-binding ABI here.
                let button = self.create_template_widget(self.menu);
                // Only the inner native button is a navigation target. The
                // cooked UserWidget otherwise contributes a second focus stop.
                if !button.set("bIsFocusable", Value::Bool(false)) {
                    return false;
                }
                let _ = button.set("buttonText", Value::Text(banner_label(&label, 80)));
                if !self.style_action_button(tree, button, &banner_label(&label, 80)) {
                    self.diagnostic("Multiplayer action layout could not be constructed.");
                    self.remove(button);
                    return false;
                }
                if !button.invoke("SetIsEnabled", &[Arg::bool("bInIsEnabled", enabled)]) {
                    self.remove(button);
                    return false;
                }
                let slot = self.attach(
                    parent,
                    self.sized(tree, button, ACTION_WIDTH, ACTION_HEIGHT),
                    "AddChildToVerticalBox",
                );
                self.set_slot_padding(slot, [0.0, 0.0, 0.0, 8.0]);
                if !slot.valid() {
                    return false;
                }
                let _ = slot.invoke(
                    "SetHorizontalAlignment",
                    &[Arg::new("InHorizontalAlignment", Value::U32(1))],
                );
                let input = button.get_object("Button_165");
                if !input.invoke("SetIsEnabled", &[Arg::bool("bInIsEnabled", enabled)]) {
                    return false;
                }
                menu.bind_button(button.0, action.clone(), enabled);
                menu.bind_button(input.0, action, enabled);
                if enabled && input.valid() {
                    self.add_navigation_target(input);
                }
            }
        }
        true
    }

    fn add_text(&self, tree: Object, parent: Object, value: &str, size: f32, width: f32) -> Object {
        let text = self.widget(tree, "/Script/UMG.TextBlock");
        self.copy_template_font(text);
        let _ = text.set("Font.Size", Value::I32(size as i32));
        let _ = text.set("WrapTextAt", Value::F32(width));
        let _ = text.invoke("SetAutoWrapText", &[Arg::bool("InAutoTextWrap", true)]);
        let _ = text.set(
            "ColorAndOpacity.SpecifiedColor",
            Value::Color4([0.82, 0.95, 1.0, 1.0]),
        );
        let _ = text.invoke("SetText", &[Arg::text("InText", value)]);
        let _ = text.invoke(
            "SetVisibility",
            &[Arg::new(
                "InVisibility",
                Value::U32(SELF_HIT_TEST_INVISIBLE),
            )],
        );
        self.attach(parent, text, "AddChildToVerticalBox")
    }

    fn style_action_button(&self, tree: Object, button: Object, label: &str) -> bool {
        // Preserve the cooked pressed delegate on Button_165, but replace its
        // nested banner layout: its fixed designer gutters scale each column
        // differently and leave a full banner's height between tiny actions.
        let input = button.get_object("Button_165");
        let source = self.template.get_object("displayedButton");
        let text = self.widget(tree, "/Script/UMG.TextBlock");
        let retainer = button.get_object("RetainerBox_1");
        if !input.valid() || !source.valid() || !text.valid() || !retainer.valid() {
            return false;
        }
        if !input.set("IsFocusable", Value::Bool(true)) {
            return false;
        }
        self.copy_template_font(text);
        let _ = text.set("Font.Size", Value::I32(38));
        let _ = text.set(
            "ColorAndOpacity.SpecifiedColor",
            Value::Color4([0.88, 0.98, 1.0, 1.0]),
        );
        // Auto-wrap caches the button's first constrained width in Slate and
        // can split even short labels. Keep actions on one line; a local
        // ScaleBox fits unusually long translated labels without overflow.
        let _ = text.set("WrapTextAt", Value::F32(0.0));
        if !text.invoke("SetAutoWrapText", &[Arg::bool("InAutoTextWrap", false)])
            || !text.invoke("SetText", &[Arg::text("InText", label)])
            || !text.invoke(
                "SetVisibility",
                &[Arg::new(
                    "InVisibility",
                    Value::U32(SELF_HIT_TEST_INVISIBLE),
                )],
            )
        {
            return false;
        }
        let label_scale = self.widget(tree, "/Script/UMG.ScaleBox");
        if !label_scale.invoke("SetStretch", &[Arg::new("InStretch", Value::U32(2))])
            || !label_scale.invoke(
                "SetStretchDirection",
                &[Arg::new("InStretchDirection", Value::U32(1))],
            )
            || !self.attach(label_scale, text, "SetContent").valid()
        {
            return false;
        }
        for (state, tint) in [
            ("Normal", [0.8, 0.9, 1.0, 1.0]),
            ("Hovered", [1.0, 1.0, 1.0, 1.0]),
            ("Pressed", [0.55, 0.8, 1.0, 1.0]),
            ("Disabled", [0.35, 0.45, 0.55, 0.65]),
        ] {
            if !input.set(
                &format!("WidgetStyle.{state}"),
                Value::Property {
                    owner: source,
                    path: "Brush".into(),
                },
            ) {
                return false;
            }
            if !input.set(
                &format!("WidgetStyle.{state}.TintColor.SpecifiedColor"),
                Value::Color4(tint),
            ) {
                return false;
            }
        }
        // Equal padding in each state prevents the label jumping on press.
        for state in ["NormalPadding", "PressedPadding"] {
            if !input.set(
                &format!("WidgetStyle.{state}"),
                Value::Margin4([40.0, 12.0, 40.0, 12.0]),
            ) {
                return false;
            }
        }
        self.remove(input);
        if !self.attach(input, label_scale, "SetContent").valid() {
            return false;
        }
        let _ = retainer.invoke_single("SetRenderShear", Value::Vec2([0.0, 0.0]));
        let _ = retainer.invoke_single("SetRetainRendering", Value::Bool(false));
        self.attach(retainer, input, "SetContent").valid()
    }

    fn create_template_widget(&self, context: Object) -> Object {
        let context = if context.valid() { context } else { self.owner };
        if !context.valid() {
            return Object::default();
        }
        let library = find("/Script/UMG.Default__WidgetBlueprintLibrary");
        library
            .call(
                "Create",
                &[
                    Arg::object("WorldContextObject", context),
                    Arg::object("WidgetType", self.template_class),
                    Arg::object("OwningPlayer", self.owner),
                ],
                "ReturnValue",
            )
            .and_then(|value| value.object())
            .unwrap_or_default()
    }

    fn sync_join_code(&self, menu: &mut NativeMenu) {
        if !self.code_entry.valid() {
            return;
        }
        if let Some(text) = self
            .code_entry
            .call("GetText", &[], "ReturnValue")
            .and_then(|value| value.string().map(str::to_owned))
        {
            menu.set_join_code(text);
        }
    }

    fn widget(&self, outer: Object, class_path: &str) -> Object {
        new_object(find(class_path), outer)
    }
    fn sized(&self, outer: Object, child: Object, width: f32, height: f32) -> Object {
        let box_widget = self.widget(outer, "/Script/UMG.SizeBox");
        if !box_widget.valid() || !child.valid() {
            return Object::default();
        }
        if width > 0.0
            && !box_widget.invoke("SetWidthOverride", &[Arg::float("InWidthOverride", width)])
        {
            return Object::default();
        }
        if height > 0.0
            && !box_widget.invoke(
                "SetHeightOverride",
                &[Arg::float("InHeightOverride", height)],
            )
        {
            return Object::default();
        }
        if !self.attach(box_widget, child, "SetContent").valid() {
            return Object::default();
        }
        box_widget
    }
    fn attach(&self, parent: Object, child: Object, function: &str) -> Object {
        parent
            .call(function, &[Arg::object("Content", child)], "ReturnValue")
            .and_then(|value| value.object())
            .unwrap_or_default()
    }
    fn remove(&self, object: Object) {
        let _ = object.invoke("RemoveFromParent", &[]);
    }

    /// Native text uses a cooked composite font.  Property copying is handled
    /// by the generic bridge, which checks the reflected type before calling
    /// Unreal's deep `CopyCompleteValue`; Rust never touches its layout.
    fn copy_template_font(&self, target: Object) {
        let source = self.template.get_object("displayedText");
        if source.valid() {
            let _ = target.set(
                "Font",
                Value::Property {
                    owner: source,
                    path: "Font".to_owned(),
                },
            );
        }
    }

    fn copy_template_code_entry_style(&self, entry: Object) {
        let source = self.template.get_object("displayedText");
        if !source.valid() {
            return;
        }
        for path in ["WidgetStyle.Font", "Font"] {
            let _ = entry.set(
                path,
                Value::Property {
                    owner: source,
                    path: "Font".to_owned(),
                },
            );
        }
        for path in [
            "WidgetStyle.ForegroundColor",
            "WidgetStyle.ReadOnlyForegroundColor",
        ] {
            let _ = entry.set(
                path,
                Value::Property {
                    owner: source,
                    path: "ColorAndOpacity".to_owned(),
                },
            );
        }
        for state in ["Normal", "Hovered", "Focused", "ReadOnly"] {
            let _ = entry.set(
                &format!("WidgetStyle.BackgroundImage{state}.DrawAs"),
                Value::U32(1),
            );
            let _ = entry.set(
                &format!("WidgetStyle.BackgroundImage{state}.TintColor.SpecifiedColor"),
                Value::Color4(if state == "Focused" {
                    [0.04, 0.15, 0.24, 1.0]
                } else {
                    [0.02, 0.07, 0.12, 1.0]
                }),
            );
        }
    }

    fn set_panel_viewport(&self, host: Object, compact: bool) {
        if !host.valid() {
            return;
        }
        let layout = find("/Script/UMG.Default__WidgetLayoutLibrary");
        let viewport = layout
            .call(
                "GetViewportSize",
                &[Arg::object("WorldContextObject", host)],
                "ReturnValue",
            )
            .and_then(|value| match value {
                Value::Vec2(size) => Some(size),
                _ => None,
            });
        let scale = layout
            .call(
                "GetViewportScale",
                &[Arg::object("WorldContextObject", host)],
                "ReturnValue",
            )
            .and_then(|value| value.float());
        let _ = host.invoke(
            "SetDesiredSizeInViewport",
            &[Arg::vec2(
                "Size",
                panel_viewport_size(viewport, scale, compact),
            )],
        );
        let _ = host.invoke(
            "SetAlignmentInViewport",
            &[Arg::vec2("Alignment", [0.0, 0.0])],
        );
        let _ = host.invoke(
            "SetPositionInViewport",
            &[
                Arg::vec2("Position", [48.0, 48.0]),
                Arg::bool("bRemoveDPIScale", false),
            ],
        );
    }

    fn set_slot_padding(&self, slot: Object, padding: [f32; 4]) {
        let _ = slot.invoke("SetPadding", &[Arg::margin("InPadding", padding)]);
    }

    fn add_navigation_target(&mut self, input: Object) {
        if !input.valid() {
            return;
        }
        if !self.focus_target.valid() {
            self.focus_target = input;
        }
        self.navigation_targets.push(input);
    }

    fn configure_navigation(&self) -> bool {
        // Explicit navigation needs the live Slate widgets. Configure it only
        // after AddToViewport has constructed the complete widget subtree.
        for pair in self.navigation_targets.windows(2) {
            for (from, to, directions) in [
                (pair[0], pair[1], [3, 4]), // Down / Next
                (pair[1], pair[0], [2, 5]), // Up / Previous
            ] {
                for direction in directions {
                    if !from.invoke(
                        "SetNavigationRuleExplicit",
                        &[
                            Arg::new("Direction", Value::U32(direction)),
                            Arg::object("InWidget", to),
                        ],
                    ) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn set_game_and_ui(&self, focus: Object, show_cursor: bool) {
        if !self.owner.valid() || !focus.valid() {
            return;
        }
        let _ = self
            .owner
            .invoke("showOrHideMouseCursor", &[Arg::bool("show", show_cursor)]);
        let library = find("/Script/UMG.Default__WidgetBlueprintLibrary");
        let _ = library.invoke(
            "SetInputMode_GameAndUI",
            &[
                Arg::object("Target", self.owner),
                Arg::object("InWidgetToFocus", focus),
                Arg::bool("bLockMouseToViewport", false),
                Arg::bool("bHideCursorDuringCapture", false),
            ],
        );
    }

    fn set_game_only(&self) {
        if !self.owner.valid() {
            return;
        }
        let _ = self
            .owner
            .invoke("showOrHideMouseCursor", &[Arg::bool("show", false)]);
        let _ = self
            .owner
            .set("activeFocusableWidget", Value::Object(Object::default()));
        let library = find("/Script/UMG.Default__WidgetBlueprintLibrary");
        let _ = library.invoke(
            "SetInputMode_GameOnly",
            &[Arg::object("PlayerController", self.owner)],
        );
    }

    fn clear_panel(&mut self, menu: &mut NativeMenu) {
        self.remove(self.panel);
        self.panel = Object::default();
        self.code_entry = Object::default();
        self.focus_target = Object::default();
        self.navigation_targets.clear();
        // Widgets are recreated on view changes. Drop their handles before
        // rebuilding so an already queued ProcessEvent cannot activate a
        // button from the prior page.
        menu.clear_button_bindings();
        if self.main_button.valid() {
            let input = self.main_button.get_object("Button_165");
            menu.bind_button(
                self.main_button.0,
                Action::new(super::ActionKind::OpenMultiplayer),
                true,
            );
            menu.bind_button(
                input.0,
                Action::new(super::ActionKind::OpenMultiplayer),
                true,
            );
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/ui/renderer.rs"]
mod tests;
