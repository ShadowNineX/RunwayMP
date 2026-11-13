//! Camera views for eliminated One Life racers. Native spectating hides the local
//! car and HUD. The remote ghost's camera presents the selected live racer.

use crate::network::RemoteCamera;
use crate::protocol::{CameraPose, Rot, Vec3};
use crate::unreal::{Arg, Object, Value, log};

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpectatorTarget {
    pub player_id: u32,
    pub actor: Object,
    pub position: [f32; 3],
    pub yaw: f32,
    pub camera: Option<RemoteCamera>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpectatorUpdate {
    WaitingForRacer,
    Following(u32, &'static str),
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ViewMode {
    #[default]
    Player,
    FreeLook,
}

#[derive(Debug, Default)]
pub(crate) struct SpectatorController {
    mode: ViewMode,
    target_id: Option<u32>,
    target_actor: Object,
    local_car: Object,
    controller: Object,
    camera: Object,
    last_view: Option<CameraPose>,
    local_was_hidden: bool,
    hud: Object,
    hud_visibility: Option<i32>,
    orbit_yaw: f32,
    orbit_pitch: f32,
}

impl SpectatorController {
    pub(crate) fn active(&self) -> bool {
        !self.local_car.is_null()
    }

    pub(crate) fn target_id(&self) -> Option<u32> {
        self.target_id
    }

    pub(crate) fn toggle_view(&mut self) {
        self.mode = match self.mode {
            ViewMode::Player => ViewMode::FreeLook,
            ViewMode::FreeLook => ViewMode::Player,
        };
    }

    pub(crate) fn update(
        &mut self,
        local_car: Object,
        controller: Object,
        candidates: &[SpectatorTarget],
        cycle: bool,
        origin: [i32; 3],
        delta: f32,
    ) -> SpectatorUpdate {
        let mut usable = usable_targets(candidates);
        usable.sort_unstable_by_key(|target| target.player_id);
        let Some(index) = target_index(&usable, self.target_id, cycle) else {
            self.detach_target();
            return SpectatorUpdate::WaitingForRacer;
        };
        let target = usable[index];
        if !local_car.valid() || !controller.valid() || target.actor.world() != local_car.world() {
            self.detach_target();
            return SpectatorUpdate::Unavailable;
        }
        let target_changed = self.target_actor != target.actor
            || self.local_car != local_car
            || self.controller != controller
            || !self.camera.valid();
        if target_changed && !self.attach(local_car, controller, target) {
            return SpectatorUpdate::Unavailable;
        }

        let (view, label) = match (self.mode, target.camera) {
            (ViewMode::Player, Some(camera)) => (local_view(camera, origin), "Player view"),
            (ViewMode::Player, None) => (orbit_view(target, 0.0, 0.0), "Chase view"),
            (ViewMode::FreeLook, _) => {
                self.read_look_input(delta);
                (
                    orbit_view(target, self.orbit_yaw, self.orbit_pitch),
                    "Free look",
                )
            }
        };
        if !self.apply_view(view) || (target_changed && !set_view_target(controller, target.actor))
        {
            self.detach_target();
            return SpectatorUpdate::Unavailable;
        }
        SpectatorUpdate::Following(target.player_id, label)
    }

    pub(crate) fn restore(&mut self, local_car: Object) {
        self.detach_target();
        let current = self.local_car;
        if current.valid() && (!local_car.valid() || current.world() == local_car.world()) {
            let _ = current.invoke(
                "SetActorHiddenInGame",
                &[Arg::bool("bNewHidden", self.local_was_hidden)],
            );
            if let Some(visibility) = self.hud_visibility {
                let _ = self
                    .hud
                    .invoke("SetVisibility", &[Arg::int("InVisibility", visibility)]);
            }
        }
        *self = Self::default();
    }

    /// Target loss leaves the eliminated pawn hidden while the next target loads.
    pub(crate) fn detach_target(&mut self) {
        let current = self.local_car;
        if current.valid() {
            // Neodash's exitSpectatorMode also calls resetCar. Leave physics
            // disabled until the next server-authorized native reset.
            let _ = current.set("isInSpectateMode", Value::Bool(false));
            let _ = current.set("spectatingGhost", Value::Object(Object::default()));
            if !self.target_actor.is_null() && self.controller.world() == current.world() {
                let _ = set_view_target(self.controller, current);
            }
        }
        self.release_camera();
    }

    fn attach(&mut self, local_car: Object, controller: Object, target: SpectatorTarget) -> bool {
        if self.local_car != local_car {
            let mode = self.mode;
            self.restore(local_car);
            self.mode = mode;
            self.local_was_hidden = local_car.get_bool("bHidden").unwrap_or(false);
            self.hud = local_car
                .call("getPlayerWidget", &[], "NewParam")
                .and_then(|value| value.object())
                .unwrap_or_default();
            self.hud_visibility = self
                .hud
                .call("GetVisibility", &[], "ReturnValue")
                .and_then(|value| value.int());
        }
        let camera = target.actor.get_object("Camera");
        if !camera.valid()
            || !target
                .actor
                .set("bFindCameraComponentWhenViewTarget", Value::Bool(true))
            || !camera.set("bUsePawnControlRotation", Value::Bool(false))
            || !camera.invoke(
                "SetAbsolute",
                &[
                    Arg::bool("bNewAbsoluteLocation", true),
                    Arg::bool("bNewAbsoluteRotation", true),
                    Arg::bool("bNewAbsoluteScale", false),
                ],
            )
            || !set_active(camera, true)
        {
            return false;
        }

        let _ = set_active(target.actor.get_object("CineCamera"), false);
        if self.camera != camera {
            self.release_camera();
        } else {
            self.last_view = None;
        }
        self.camera = camera;
        self.target_id = Some(target.player_id);
        self.target_actor = target.actor;
        self.local_car = local_car;
        self.controller = controller;
        if !local_car.set("spectatingGhost", Value::Object(target.actor))
            || (local_car.get_bool("isInSpectateMode") != Some(true)
                && (!local_car.invoke("enterSpectateMode", &[])
                    || local_car.get_bool("isInSpectateMode") != Some(true)))
        {
            self.detach_target();
            return false;
        }
        // Native spectator ticks move this pawn to the observed ghost. Hide
        // the pawn and its driving HUD while the ghost supplies the camera.
        if local_car.get_bool("bHidden") != Some(true)
            && !local_car.invoke("SetActorHiddenInGame", &[Arg::bool("bNewHidden", true)])
        {
            self.detach_target();
            return false;
        }
        if self.hud_visibility.is_some() {
            let _ = self
                .hud
                .invoke("SetVisibility", &[Arg::int("InVisibility", 2)]);
        }
        log(&format!(
            "Spectator camera attached to player {}.",
            target.player_id
        ));
        true
    }

    fn release_camera(&mut self) {
        if self.camera.valid() {
            let _ = set_active(self.camera, false);
        }
        self.target_id = None;
        self.target_actor = Object::default();
        self.camera = Object::default();
        self.last_view = None;
    }

    fn read_look_input(&mut self, delta: f32) {
        if self.controller.get_bool("isInPauseMenu") == Some(true) {
            return;
        }
        let gamepad = self.controller.get_bool("usingGamepad") == Some(true);
        let (x, y) = if gamepad {
            let scale = 120.0 * delta;
            (
                -axis(self.controller, "gamepadX") * scale,
                axis(self.controller, "gamepadY") * scale,
            )
        } else {
            (
                axis(self.controller, "mouseX"),
                -axis(self.controller, "mouseY"),
            )
        };
        self.orbit_yaw = (self.orbit_yaw + x).rem_euclid(360.0);
        self.orbit_pitch = (self.orbit_pitch + y).clamp(-70.0, 32.0);
    }

    fn apply_view(&mut self, view: CameraPose) -> bool {
        if self.last_view == Some(view) {
            return true;
        }
        if !self.camera.invoke(
            "K2_SetWorldLocationAndRotation",
            &[
                Arg::vec3(
                    "NewLocation",
                    [view.location.x, view.location.y, view.location.z],
                ),
                Arg::rot3(
                    "NewRotation",
                    [view.rotation.pitch, view.rotation.yaw, view.rotation.roll],
                ),
                Arg::bool("bSweep", false),
                Arg::bool("bTeleport", true),
            ],
        ) || (self.last_view.is_none_or(|old| old.fov != view.fov)
            && !self
                .camera
                .invoke("SetFieldOfView", &[Arg::float("InFieldOfView", view.fov)]))
        {
            return false;
        }
        self.last_view = Some(view);
        true
    }
}

pub(crate) fn capture_player_camera(controller: Object) -> Option<CameraPose> {
    let camera = controller.get_object("PlayerCameraManager");
    let [x, y, z] = camera
        .call("GetCameraLocation", &[], "ReturnValue")?
        .vec3()?;
    let [pitch, yaw, roll] = camera
        .call("GetCameraRotation", &[], "ReturnValue")?
        .vec3()?;
    let fov = camera.call("GetFOVAngle", &[], "ReturnValue")?.float()?;
    Some(CameraPose {
        location: Vec3 { x, y, z },
        rotation: Rot { pitch, yaw, roll },
        fov,
    })
}

fn orbit_view(target: SpectatorTarget, yaw_offset: f32, pitch_offset: f32) -> CameraPose {
    let yaw = target.yaw + yaw_offset;
    let pitch = -8.0 + pitch_offset;
    let (yaw_sin, yaw_cos) = yaw.to_radians().sin_cos();
    let (pitch_sin, pitch_cos) = pitch.to_radians().sin_cos();
    let distance = 800.0;
    let [x, y, z] = target.position;
    CameraPose {
        location: Vec3 {
            x: x - distance * pitch_cos * yaw_cos,
            y: y - distance * pitch_cos * yaw_sin,
            z: z + 150.0 - distance * pitch_sin,
        },
        rotation: Rot {
            pitch,
            yaw,
            roll: 0.0,
        },
        fov: 90.0,
    }
}

fn local_view(camera: RemoteCamera, origin: [i32; 3]) -> CameraPose {
    let [x, y, z] = std::array::from_fn(|i| (camera.position[i] - f64::from(origin[i])) as f32);
    let [pitch, yaw, roll] = camera.rotation;
    CameraPose {
        location: Vec3 { x, y, z },
        rotation: Rot { pitch, yaw, roll },
        fov: camera.fov,
    }
}

fn axis(controller: Object, name: &str) -> f32 {
    controller
        .get_float(name)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn set_active(component: Object, active: bool) -> bool {
    component.invoke(
        "SetActive",
        &[Arg::bool("bNewActive", active), Arg::bool("bReset", true)],
    )
}

fn set_view_target(controller: Object, target: Object) -> bool {
    controller.invoke(
        "SetViewTargetWithBlend",
        &[
            Arg::object("NewViewTarget", target),
            Arg::float("BlendTime", 0.0),
            Arg::int("BlendFunc", 0),
            Arg::float("BlendExp", 0.0),
            Arg::bool("bLockOutgoing", false),
        ],
    )
}

fn usable_targets(candidates: &[SpectatorTarget]) -> Vec<SpectatorTarget> {
    candidates
        .iter()
        .copied()
        .filter(|target| target.actor.valid())
        .collect()
}

fn target_index(targets: &[SpectatorTarget], current: Option<u32>, cycle: bool) -> Option<usize> {
    if targets.is_empty() {
        return None;
    }
    Some(
        current
            .and_then(|id| targets.iter().position(|target| target.player_id == id))
            .map_or(0, |index| (index + usize::from(cycle)) % targets.len()),
    )
}

#[cfg(test)]
#[path = "../../tests/unit/game/spectator.rs"]
mod tests;
