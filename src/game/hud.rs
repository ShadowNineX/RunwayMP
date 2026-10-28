//! Native HUD markers for remote racers.
//!
//! The game already lays out the local progress marker correctly for every
//! viewport scale. Remote markers copy that CanvasPanelSlot baseline instead
//! of guessing pixel offsets.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::unreal::{Arg, Object, Value, find, new_object};

#[derive(Debug, Default)]
pub struct RemoteHud {
    hud: Object,
    canvas: Object,
    markers: HashMap<u32, (Object, Object, String)>,
    last_discovery: Option<Instant>,
}

const DISCOVERY_PERIOD: Duration = Duration::from_millis(500);

fn vec2(value: Option<Value>) -> Option<[f32; 2]> {
    match value? {
        Value::Vec2(value) => Some(value),
        _ => None,
    }
}

impl RemoteHud {
    pub fn clear(&mut self) {
        for (_, (icon, name, _)) in self.markers.drain() {
            for widget in [icon, name] {
                if widget.valid() {
                    let _ = widget.invoke("RemoveFromParent", &[]);
                }
            }
        }
        self.hud = Object::default();
        self.canvas = Object::default();
        self.last_discovery = None;
    }

    fn discover(&mut self, world: Object) -> Option<(Object, Object)> {
        let current = self.hud;
        let now = Instant::now();
        let search_due = !current.valid()
            || current.world() != world
            || self
                .last_discovery
                .is_none_or(|last| now.duration_since(last) >= DISCOVERY_PERIOD);
        if !search_due {
            let player_position = current.get_object("playerPos");
            let slot = player_position.get_object("Slot");
            let canvas = slot.get_object("Parent");
            if player_position.valid() && slot.valid() && canvas.valid() {
                self.canvas = canvas;
                return Some((player_position, slot));
            }
        }
        self.last_discovery = Some(now);
        let hud = crate::unreal::find_first("playerWidget_C");
        if !hud.valid() || hud.world() != world {
            if !current.valid() || current.world() != world {
                self.clear();
            }
            return None;
        }
        if hud != self.hud {
            self.clear();
            self.hud = hud;
        }
        let player_position = hud.get_object("playerPos");
        let slot = player_position.get_object("Slot");
        let canvas = slot.get_object("Parent");
        if !player_position.valid() || !slot.valid() || !canvas.valid() {
            return None;
        }
        self.canvas = canvas;
        Some((player_position, slot))
    }

    fn layout(world: Object) -> Option<([f32; 2], f32)> {
        let layout = find("/Script/UMG.Default__WidgetLayoutLibrary");
        let viewport = vec2(layout.call(
            "GetViewportSize",
            &[Arg::object("WorldContextObject", world)],
            "ReturnValue",
        ))?;
        let scale = layout
            .call(
                "GetViewportScale",
                &[Arg::object("WorldContextObject", world)],
                "ReturnValue",
            )
            .and_then(|value| value.float())
            .filter(|value| value.is_finite() && *value > 0.0)?;
        Some((viewport, scale))
    }

    pub fn local_progress(&mut self, world: Object) -> Option<f32> {
        let (_, slot) = self.discover(world)?;
        let (viewport, scale) = Self::layout(world)?;
        let position = vec2(slot.call("GetPosition", &[], "ReturnValue"))?;
        let width = viewport[0] / scale;
        let value = position[0] / width;
        (width.is_finite() && width > 0.0 && value.is_finite() && (0.0..=1.0).contains(&value))
            .then_some(value)
    }

    /// Adds or updates a marker using the local marker's CanvasPanelSlot as a
    /// layout template. Callers provide only validated normalized progress.
    pub fn update(&mut self, world: Object, player_id: u32, progress: f32, display_name: &str) {
        if !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
            self.remove(player_id);
            return;
        }
        let Some((_, local_slot)) = self.discover(world) else {
            return;
        };
        let Some((viewport, scale)) = Self::layout(world) else {
            return;
        };
        let Some(local_position) = vec2(local_slot.call("GetPosition", &[], "ReturnValue")) else {
            return;
        };
        let Some(local_size) = vec2(local_slot.call("GetSize", &[], "ReturnValue")) else {
            return;
        };
        let width = viewport[0] / scale;
        let template_icon = self.hud.get_object("playerPosProgressIcon");
        let template_text = self.hud.get_object("dangerText");
        if !template_icon.valid() || !template_text.valid() || !width.is_finite() || width <= 0.0 {
            return;
        }
        if !self.markers.contains_key(&player_id) {
            let icon = new_object(template_icon.class(), self.hud);
            let name = new_object(template_text.class(), self.hud);
            let icon_slot = self
                .canvas
                .call(
                    "AddChildToCanvas",
                    &[Arg::object("Content", icon)],
                    "ReturnValue",
                )
                .and_then(|value| value.object())
                .unwrap_or_default();
            let name_slot = self
                .canvas
                .call(
                    "AddChildToCanvas",
                    &[Arg::object("Content", name)],
                    "ReturnValue",
                )
                .and_then(|value| value.object())
                .unwrap_or_default();
            // Do not retain partial Canvas children. A failed returned slot
            // means Unreal did not attach the widget safely.
            if !icon.valid() || !name.valid() || !icon_slot.valid() || !name_slot.valid() {
                for widget in [icon, name] {
                    let _ = widget.invoke("RemoveFromParent", &[]);
                }
                return;
            }
            let _ = icon.set(
                "Brush",
                Value::Property {
                    owner: template_icon,
                    path: "Brush".into(),
                },
            );
            let _ = icon.invoke(
                "SetBrush",
                &[Arg::property("InBrush", template_icon, "Brush")],
            );
            let _ = name.set(
                "Font",
                Value::Property {
                    owner: template_text,
                    path: "Font".into(),
                },
            );
            let _ = name.set("Font.Size", Value::I32(14));
            let _ = name.invoke("SetFont", &[Arg::property("InFontInfo", name, "Font")]);
            let _ = name.set("ColorAndOpacity.SpecifiedColor", Value::Color4([1.0; 4]));
            let _ = name.set("ColorAndOpacity.ColorUseRule", Value::U32(0));
            let _ = name.invoke(
                "SetColorAndOpacity",
                &[Arg::property("InColorAndOpacity", name, "ColorAndOpacity")],
            );
            let _ = name.invoke("SetJustification", &[Arg::int("InJustification", 1)]);
            for widget in [icon, name] {
                let _ = widget.invoke("SetVisibility", &[Arg::int("InVisibility", 4)]);
            }
            for (slot, alignment, size, z_order) in [
                (icon_slot, None, local_size, 11),
                (name_slot, Some([0.5, 1.0]), [260.0, 24.0], 12),
            ] {
                let _ = slot.invoke(
                    "SetAnchors",
                    &[Arg::property("InAnchors", local_slot, "LayoutData.Anchors")],
                );
                if let Some(alignment) = alignment {
                    let _ = slot.invoke("SetAlignment", &[Arg::vec2("InAlignment", alignment)]);
                } else {
                    let _ = slot.invoke(
                        "SetAlignment",
                        &[Arg::property(
                            "InAlignment",
                            local_slot,
                            "LayoutData.Alignment",
                        )],
                    );
                }
                let _ = slot.invoke("SetZOrder", &[Arg::int("InZOrder", z_order)]);
                let _ = slot.invoke("SetSize", &[Arg::vec2("InSize", size)]);
            }
            self.markers.insert(player_id, (icon, name, String::new()));
        }
        let Some((icon, name)) = self
            .markers
            .get(&player_id)
            .map(|(icon, name, _)| (*icon, *name))
        else {
            return;
        };
        if !icon.valid() || !name.valid() {
            self.remove(player_id);
            return;
        }
        let x = progress.clamp(0.0, 1.0) * width;
        let icon_slot = icon.get_object("Slot");
        let name_slot = name.get_object("Slot");
        if !icon_slot.valid() || !name_slot.valid() {
            self.remove(player_id);
            return;
        }
        let _ = icon_slot.invoke(
            "SetPosition",
            &[Arg::vec2("InPosition", [x, local_position[1]])],
        );
        let name_lane = (player_id % 3) as f32;
        let name_x = x.clamp(130.0_f32.min(width * 0.5), (width - 130.0).max(width * 0.5));
        let _ = name_slot.invoke(
            "SetPosition",
            &[Arg::vec2(
                "InPosition",
                [
                    name_x,
                    local_position[1] - local_size[1] * 0.5 - 4.0 - name_lane * 24.0,
                ],
            )],
        );
        let label = format!("{display_name} #{player_id}");
        let Some((_, _, old)) = self.markers.get_mut(&player_id) else {
            return;
        };
        if *old != label {
            let _ = name.invoke("SetText", &[Arg::text("InText", label.clone())]);
            let _ = name.invoke("SetJustification", &[Arg::int("InJustification", 1)]);
            let _ = name.set("ColorAndOpacity.SpecifiedColor", Value::Color4([1.0; 4]));
            *old = label;
        }
    }

    pub fn remove(&mut self, player_id: u32) {
        if let Some((icon, name, _)) = self.markers.remove(&player_id) {
            for widget in [icon, name] {
                if widget.valid() {
                    let _ = widget.invoke("RemoveFromParent", &[]);
                }
            }
        }
    }
}
