//! Game-thread-only multiplayer orchestration.
//!
//! This module contains game policy.  The UE4SS bridge only implements the
//! reflected operations requested through [`GameRuntime`]; it must not decide
//! whether a match may start, which native events are suppressed, or when a
//! ghost may become collidable.

mod cache_identity;
mod entity_manager;
mod hud;
mod math;
mod observations;
mod state;
mod vehicle;

pub use cache_identity::NativeContentIdentity;
pub use entity_manager::{EntityManager, GameEvent, NetworkPort};
pub use hud::RemoteHud;
pub use math::{MotionPhase, interpolate_angle, piston_phase, rotor_phase};
pub use observations::NativeMapObserver;
pub use state::{
    Anchor, Animation, ApprovedMap, GameStatus, Pose, RemotePacket, RuleSet, SpawnGrant, Vec3,
};
pub use vehicle::*;
