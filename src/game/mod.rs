//! Game-thread-only multiplayer orchestration.
//!
//! This module contains game policy.  The UE4SS bridge only implements the
//! reflected operations requested through [`GameRuntime`]; it must not decide
//! whether a match may start, which native events are suppressed, or when a
//! ghost may become collidable.

mod cache_identity;
pub(crate) mod campaign;
mod entity_manager;
mod hud;
mod math;
mod observations;
mod remote_effects;
mod spectator;
mod state;
mod vehicle;

pub use cache_identity::NativeContentIdentity;
pub use entity_manager::{EntityManager, GameEvent, NetworkPort};
pub(crate) use entity_manager::{
    SPECTATOR_CAMERA_EVENT_POLICY, managed_restart_input, native_car_death, native_deleter_check,
    native_finish_event, spectator_camera_input,
};
pub use hud::RemoteHud;
pub use math::{MotionPhase, interpolate_angle, piston_phase, rotor_phase};
pub use observations::NativeMapObserver;
pub(crate) use remote_effects::RemoteEffects;
pub(crate) use spectator::{
    SpectatorController, SpectatorTarget, SpectatorUpdate, capture_player_camera,
};
pub use state::{
    Anchor, Animation, ApprovedMap, GameStatus, Pose, RemotePacket, RuleSet, SpawnGrant, Vec3,
};
pub use vehicle::*;
