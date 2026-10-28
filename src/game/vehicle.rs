//! Reflected vehicle cosmetics, animation, impulses, and collision setup.
use crate::{
    network::Wheel,
    protocol::VehicleAnimation,
    unreal::{Arg, Object, Value},
};

const VEHICLE_CHANNEL: i32 = 6;
const COLLISION_IGNORE: i32 = 0;
const COLLISION_PHYSICS_ONLY: i32 = 2;
const COLLISION_BLOCK: i32 = 2;

fn call(object: Object, name: &str, args: &[Arg<'_>]) -> bool {
    object.valid() && object.invoke(name, args)
}
fn mesh(car: Object) -> Object {
    car.get_object("Mesh")
}
fn expected_car(car: Object) -> bool {
    car.valid() && car.class_name().contains("newCar_C")
}
fn chassis_bone(mesh: Object) -> bool {
    mesh.valid()
        && mesh
            .call(
                "GetBoneIndex",
                &[Arg::new("BoneName", Value::Name("ohwowArma".into()))],
                "ReturnValue",
            )
            .and_then(|v| v.int())
            .is_some_and(|index| index >= 0)
}
fn expected_physics(asset: Object) -> bool {
    asset.valid() && asset.full_name().contains("newCarPhys")
}
fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}
pub fn capture_wheels(car: Object) -> Option<[Wheel; 4]> {
    let mut wheels = [Wheel::default(); 4];
    for (index, name) in [
        "wheelFrontRight",
        "wheelFrontLeft",
        "wheelBackRight",
        "wheelBackLeft",
    ]
    .iter()
    .enumerate()
    {
        let component = car.get_object(name);
        if !component.valid() || !component.get_object("StaticMesh").valid() {
            return None;
        }
        let center = component
            .call("K2_GetComponentLocation", &[], "ReturnValue")?
            .vec3()?;
        let scale = component
            .call("K2_GetComponentScale", &[], "ReturnValue")?
            .vec3()?;
        let bounds = component.call_multi("GetLocalBounds", &[], &["Min", "Max"])?;
        let min = bounds.first()?.vec3()?;
        let max = bounds.get(1)?.vec3()?;
        let radius = ((max[0] - min[0]).abs() * scale[0].abs())
            .max((max[2] - min[2]).abs() * scale[2].abs())
            * 0.5;
        if !radius.is_finite() || !(10. ..=150.).contains(&radius) {
            return None;
        }
        wheels[index] = Wheel {
            center: center.map(f64::from),
            radius: f64::from(radius),
        };
    }
    Some(wheels)
}
pub fn wheel_velocities(car: Object, wheels: &[Wheel; 4]) -> Option<[[f64; 3]; 4]> {
    let mesh = mesh(car);
    if !mesh.valid() {
        return None;
    }
    let mut out = [[0.; 3]; 4];
    for (index, wheel) in wheels.iter().enumerate() {
        let point = wheel.center.map(|v| v as f32);
        let value = mesh
            .call(
                "GetPhysicsLinearVelocityAtPoint",
                &[
                    Arg::new("BoneName", Value::Name("ohwowArma".into())),
                    Arg::vec3("Point", point),
                ],
                "ReturnValue",
            )?
            .vec3()?;
        out[index] = value.map(f64::from);
    }
    Some(out)
}

pub fn can_bump(car: Object) -> bool {
    if !car.valid() || !mesh(car).valid() {
        return false;
    }
    [
        "isDead",
        "disableTickAndPhysics",
        "isInSpawnAnimation",
        "outOfZBounds",
        "reachedTheFinishLine",
        "isStopwatchPausedInSpectateMode",
    ]
    .iter()
    .all(|p| car.get_bool(p) == Some(false))
        && ["isPlayerControllable", "isSimulatingPhysics"]
            .iter()
            .all(|p| car.get_bool(p) == Some(true))
}

pub fn apply_bump(car: Object, delta_velocity: [f32; 3]) -> bool {
    if !can_bump(car) || !finite(&delta_velocity) {
        return false;
    }
    let length_squared: f32 = delta_velocity.iter().map(|v| v * v).sum();
    if !(0.0001..=160_000.).contains(&length_squared) {
        return false;
    }
    call(
        mesh(car),
        "AddImpulse",
        &[
            Arg::vec3("Impulse", delta_velocity),
            Arg::new("BoneName", Value::Name("ohwowArma".into())),
            Arg::bool("bVelChange", true),
        ],
    )
}

pub fn capture_animation(car: Object) -> VehicleAnimation {
    let mut animation = VehicleAnimation::default();
    if !car.valid() {
        return animation;
    }
    let anim = mesh(car).get_object("AnimScriptInstance");
    if !anim.valid() {
        return animation;
    }
    let Some(z) = anim.array_f32_read("currentWheelZOffsets") else {
        return animation;
    };
    let Some(spin) = anim.array_f32_read("wheelRotationValues") else {
        return animation;
    };
    let Some(hover) = car.array_f32_read("hoverValuePerWheel") else {
        return animation;
    };
    if z.len() != 5 || spin.len() != 4 || hover.len() != 4 {
        return animation;
    }
    animation.wheel_z.copy_from_slice(&z);
    for i in 0..4 {
        animation.wheel_spin[i] = spin[i].rem_euclid(360.);
        animation.wheel_hover[i] = hover[i];
    }
    animation.wheel_steer = anim.get_float("turnAngle").unwrap_or(0.).rem_euclid(360.);
    animation.body_roll = anim.get_float("bodyRollAngle").unwrap_or(0.);
    animation.body_pitch = anim.get_float("bodyPitchAngle").unwrap_or(0.);
    animation.drift_lift = car.get_float("driftLiftupEffect").unwrap_or(0.);
    animation.drift_bounce = car.get_float("driftLiftupEffectBounce").unwrap_or(0.);
    animation.flags =
        1 | if car.get_bool("isDrifting") == Some(true) {
            2
        } else {
            0
        } | if car.get_bool("isBoosting") == Some(true) {
            4
        } else {
            0
        } | if car.get_bool("isHovering") == Some(true) {
            8
        } else {
            0
        } | if can_bump(car) { 16 } else { 0 };
    if finite(&animation.wheel_z)
        && finite(&animation.wheel_spin)
        && finite(&animation.wheel_hover)
        && animation.wheel_hover.iter().all(|v| (0. ..=1.).contains(v))
        && animation.wheel_z.iter().all(|v| v.abs() <= 1000.)
        && animation.wheel_spin.iter().all(|v| v.abs() <= 360.)
        && animation.wheel_steer.abs() <= 360.
        && animation.body_roll.abs() <= 360.
        && animation.body_pitch.abs() <= 360.
        && animation.flags & !31 == 0
    {
        animation
    } else {
        VehicleAnimation::default()
    }
}

pub fn apply_animation(ghost: Object, animation: VehicleAnimation, delta_seconds: f32) {
    if !ghost.valid() {
        return;
    }
    let valid = animation.flags & 1 != 0;
    let was_boosting = ghost
        .get_bool("currentLerpedState.isBoosting")
        .unwrap_or(false);
    let previous_hover = ghost.array_f32_read("currentLerpedState.animData.hoverValuePerWheel");
    let was_drifting = ghost
        .get_bool("currentLerpedState.isDrifting")
        .unwrap_or(false);
    let value = if valid {
        animation
    } else {
        VehicleAnimation::default()
    };
    let _ = ghost.set("DeltaTime", Value::F32(delta_seconds));
    let _ = ghost.array_f32_write(
        "currentLerpedState.animData.currentWheelZOffsets",
        &value.wheel_z,
    );
    let _ = ghost.array_f32_write(
        "currentLerpedState.animData.wheelRotationValues",
        &value.wheel_spin,
    );
    let _ = ghost.array_f32_write(
        "currentLerpedState.animData.hoverValuePerWheel",
        &value.wheel_hover,
    );
    let _ = ghost.set(
        "currentLerpedState.isDrifting",
        Value::Bool(valid && value.flags & 2 != 0),
    );
    let _ = ghost.set(
        "currentLerpedState.isBoosting",
        Value::Bool(valid && value.flags & 4 != 0),
    );
    let _ = ghost.set(
        "currentLerpedState.animData.wheelZAngleOffset",
        Value::F32(value.wheel_steer),
    );
    let _ = ghost.set(
        "currentLerpedState.animData.driftLiftupEffect",
        Value::F32(value.drift_lift),
    );
    let _ = ghost.set(
        "currentLerpedState.animData.driftLiftupBounce",
        Value::F32(value.drift_bounce),
    );
    let instance = mesh(ghost).get_object("AnimScriptInstance");
    if instance.valid() {
        let _ = instance.set("ghostRef", Value::Object(ghost));
        let _ = instance.set("turnAngle", Value::F32(value.wheel_steer));
        let _ = instance.set("bodyRollAngle", Value::F32(value.body_roll));
        let _ = instance.set("bodyPitchAngle", Value::F32(value.body_pitch));
        let _ = instance.set("driftLiftupEffect", Value::F32(value.drift_lift));
        let _ = instance.set("driftLiftUpBounce", Value::F32(value.drift_bounce));
        let _ = instance.array_f32_write("currentWheelZOffsets", &value.wheel_z);
        let _ = instance.array_f32_write("wheelRotationValues", &value.wheel_spin);
        let _ = instance.array_f32_write("hovering", &value.wheel_hover);
    }
    let boosting = valid && value.flags & 4 != 0;
    if boosting != was_boosting {
        let timeline = ghost.get_object("Timeline_0");
        let _ = call(
            timeline,
            if boosting { "PlayFromStart" } else { "Stop" },
            &[],
        );
        for name in ["booster1", "booster2"] {
            let component = ghost.get_object(name);
            let _ = call(
                component,
                if boosting { "Activate" } else { "Deactivate" },
                &[Arg::bool("bReset", false)],
            );
        }
    }
    let drifting = valid && value.flags & 2 != 0;
    if drifting != was_drifting {
        let trigger = ghost.get_object("driftTrigger");
        let _ = call(
            trigger,
            if drifting { "PlayFromStart" } else { "Reverse" },
            &[],
        );
        let _ = call(
            ghost,
            if drifting {
                "spawnSplineDriftActor"
            } else {
                "deactivateSplineDriftActor"
            },
            &[],
        );
    }
    if previous_hover.is_some_and(|previous| previous != value.wheel_hover) {
        let _ = call(ghost, "handleHovering", &[]);
    }
}

pub fn capture_appearance(manager: Object) -> String {
    manager
        .call(
            "getLocalCarCosmeticsToStringForLeaderboards",
            &[],
            "outString",
        )
        .and_then(|v| v.string().map(str::to_owned))
        .unwrap_or_default()
}

fn valid_appearance(appearance: &str) -> bool {
    let fields: Vec<_> = appearance.split(',').collect();
    if appearance.is_empty() || appearance.len() > 1024 || fields.len() != 12 {
        return false;
    }
    for (index, field) in fields.iter().enumerate() {
        if !matches!(index, 6 | 10 | 11) {
            if field
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && (0. ..=100.).contains(v))
                .is_none()
            {
                return false;
            }
            continue;
        }
        if index == 6 && (*field == "None" || field.is_empty()) {
            continue;
        }
        if field.len() > 256
            || !(field.starts_with("/Game/vehicles/")
                || (index == 6 && field.starts_with("/Game/cosmetics/animatedDecals/")))
            || !field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b'.'))
        {
            return false;
        }
        let slash = field.rfind('/');
        let dot = field.find('.');
        if slash.is_none()
            || dot.is_none()
            || dot <= Some(slash.unwrap() + 1)
            || field.matches('.').count() != 1
            || field.contains("//")
            || field[dot.unwrap() + 1..] != field[slash.unwrap() + 1..dot.unwrap()]
        {
            return false;
        }
    }
    true
}
pub fn apply_appearance(ghost: Object, manager: Object, appearance: &str) -> bool {
    if !ghost.valid() || !manager.valid() || !valid_appearance(appearance) {
        return false;
    }
    let fields: Vec<_> = appearance.split(',').collect();
    for (index, expected) in [
        (6, "MaterialInstance"),
        (10, "SkeletalMesh"),
        (11, "StaticMesh"),
    ] {
        if index == 6 && (fields[index].is_empty() || fields[index] == "None") {
            continue;
        }
        let asset = crate::unreal::find(fields[index]);
        if !asset.valid() || !asset.class_name().contains(expected) {
            return false;
        }
    }
    let Some(mut convert) = manager.prepare("convertCosmeticStringToCosmetics") else {
        return false;
    };
    let Some(mut initialize) = ghost.prepare("initializeCosmetics") else {
        return false;
    };
    if !convert.write("inString", Value::String(appearance.into())) || !convert.call() {
        return false;
    }
    for (source, target) in [
        ("carWheels", "wheelCosmetic"),
        ("carBody", "bodyCosmetic"),
        ("primaryColor", "primaryColorCosmetic"),
        ("secondaryColor", "secondaryColorCosmetic"),
        ("animatedDecal", "animatedDecalCosmetic"),
    ] {
        if !initialize.copy_from(target, &convert, &format!("ghostCosmetics.{source}")) {
            return false;
        }
    }
    initialize.call()
}

#[derive(Debug, Default)]
pub struct LocalCollisionSettings {
    mesh: Object,
    response: Option<i32>,
}
impl LocalCollisionSettings {
    pub fn enable_local(&mut self, car: Object) -> bool {
        let mesh = mesh(car);
        if !expected_car(car)
            || !mesh.valid()
            || !chassis_bone(mesh)
            || mesh
                .call("GetCollisionObjectType", &[], "ReturnValue")
                .and_then(|v| v.int())
                != Some(VEHICLE_CHANNEL)
        {
            return false;
        }
        if self.mesh != mesh {
            self.restore_local();
            self.mesh = mesh;
            self.response = mesh
                .call(
                    "GetCollisionResponseToChannel",
                    &[Arg::int("Channel", VEHICLE_CHANNEL)],
                    "ReturnValue",
                )
                .and_then(|v| v.int());
        }
        call(
            mesh,
            "SetCollisionResponseToChannel",
            &[
                Arg::int("Channel", VEHICLE_CHANNEL),
                Arg::int("NewResponse", COLLISION_BLOCK),
            ],
        )
    }
    pub fn restore_local(&mut self) {
        if let Some(response) = self.response.filter(|_| self.mesh.valid()) {
            let _ = call(
                self.mesh,
                "SetCollisionResponseToChannel",
                &[
                    Arg::int("Channel", VEHICLE_CHANNEL),
                    Arg::int("NewResponse", response),
                ],
            );
        }
        self.mesh = Object::default();
        self.response = None;
    }
}
pub fn configure_remote_collision(ghost: Object, local_car: Object) -> bool {
    let remote = mesh(ghost);
    let local = mesh(local_car);
    if !expected_car(local_car) || !remote.valid() || !local.valid() || !chassis_bone(local) {
        return false;
    }
    let asset = local.get_object("PhysicsAssetOverride");
    let asset = if asset.valid() {
        asset
    } else {
        local.get_object("PhysicsAsset")
    };
    if !expected_physics(asset) {
        return false;
    }
    call(
        ghost,
        "SetActorEnableCollision",
        &[Arg::bool("bNewActorEnableCollision", false)],
    ) && call(
        remote,
        "SetPhysicsAsset",
        &[
            Arg::object("NewPhysicsAsset", asset),
            Arg::bool("bForceReInit", true),
        ],
    ) && call(
        remote,
        "SetSimulatePhysics",
        &[Arg::bool("bSimulate", false)],
    ) && call(
        remote,
        "SetAllBodiesSimulatePhysics",
        &[Arg::bool("bNewSimulate", false)],
    ) && call(
        remote,
        "SetEnableGravity",
        &[Arg::bool("bGravityEnabled", false)],
    ) && call(
        remote,
        "SetGenerateOverlapEvents",
        &[Arg::bool("bInGenerateOverlapEvents", false)],
    ) && call(
        remote,
        "SetCollisionResponseToAllChannels",
        &[Arg::int("NewResponse", COLLISION_IGNORE)],
    ) && call(
        remote,
        "SetCollisionObjectType",
        &[Arg::int("Channel", VEHICLE_CHANNEL)],
    ) && call(
        remote,
        "SetCollisionResponseToChannel",
        &[
            Arg::int("Channel", VEHICLE_CHANNEL),
            Arg::int("NewResponse", COLLISION_BLOCK),
        ],
    ) && chassis_bone(remote)
        && set_remote_collision_enabled(ghost, false)
}
pub fn set_remote_collision_enabled(ghost: Object, enabled: bool) -> bool {
    let remote = mesh(ghost);
    if !remote.valid() {
        return false;
    }
    let disable = || {
        for name in [
            "wheelFrontRight",
            "wheelFrontLeft",
            "wheelBackRight",
            "wheelBackLeft",
        ] {
            let wheel = ghost.get_object(name);
            if wheel.valid() {
                let _ = call(
                    wheel,
                    "SetCollisionEnabled",
                    &[Arg::int("NewType", COLLISION_IGNORE)],
                );
            }
        }
        let mesh_disabled = call(
            remote,
            "SetCollisionEnabled",
            &[Arg::int("NewType", COLLISION_IGNORE)],
        );
        let actor_disabled = call(
            ghost,
            "SetActorEnableCollision",
            &[Arg::bool("bNewActorEnableCollision", false)],
        );
        mesh_disabled && actor_disabled
    };
    if !enabled {
        return disable();
    }
    if !call(
        ghost,
        "SetActorEnableCollision",
        &[Arg::bool("bNewActorEnableCollision", false)],
    ) || !call(
        remote,
        "SetCollisionEnabled",
        &[Arg::int("NewType", COLLISION_PHYSICS_ONLY)],
    ) {
        let _ = disable();
        return false;
    }
    for name in [
        "wheelFrontRight",
        "wheelFrontLeft",
        "wheelBackRight",
        "wheelBackLeft",
    ] {
        let wheel = ghost.get_object(name);
        if !wheel.valid() {
            continue;
        }
        let force_ignore = || {
            call(
                wheel,
                "SetCollisionEnabled",
                &[Arg::int("NewType", COLLISION_IGNORE)],
            )
        };
        if !force_ignore() {
            let _ = disable();
            return false;
        }
        if !wheel.get_object("StaticMesh").valid() {
            continue;
        }
        let configured = call(
            wheel,
            "SetSimulatePhysics",
            &[Arg::bool("bSimulate", false)],
        ) && call(
            wheel,
            "SetEnableGravity",
            &[Arg::bool("bGravityEnabled", false)],
        ) && call(
            wheel,
            "SetGenerateOverlapEvents",
            &[Arg::bool("bInGenerateOverlapEvents", false)],
        ) && call(
            wheel,
            "SetCollisionResponseToAllChannels",
            &[Arg::int("NewResponse", COLLISION_IGNORE)],
        ) && call(
            wheel,
            "SetCollisionObjectType",
            &[Arg::int("Channel", VEHICLE_CHANNEL)],
        ) && call(
            wheel,
            "SetCollisionResponseToChannel",
            &[
                Arg::int("Channel", VEHICLE_CHANNEL),
                Arg::int("NewResponse", COLLISION_BLOCK),
            ],
        ) && call(
            wheel,
            "SetCollisionEnabled",
            &[Arg::int("NewType", COLLISION_PHYSICS_ONLY)],
        );
        if !configured && !force_ignore() {
            let _ = disable();
            return false;
        }
    }
    call(
        ghost,
        "SetActorEnableCollision",
        &[Arg::bool("bNewActorEnableCollision", true)],
    )
}
