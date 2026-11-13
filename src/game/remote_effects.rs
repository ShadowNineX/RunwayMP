//! Visual-only effects for events that were authorized for another racer.
//!
//! Remote crashes deliberately use Neodash's cooked Niagara system directly.
//! They never call `newCar_C::Death`, which would mutate the local player's
//! pawn and can trigger local retry or One Life state.

use crate::unreal::{Arg, Object, find, load_asset};

const DEATH_EFFECT_ASSET: &str = "/Game/effects/NS_deathEffect.NS_deathEffect";
const EXPLOSION_SOUND_ASSET: &str = "/Game/audio/SFX/Car/death/CUE_carExplode.CUE_carExplode";
const NIAGARA_LIBRARY: &str = "/Script/Niagara.Default__NiagaraFunctionLibrary";
const GAMEPLAY_STATICS: &str = "/Script/Engine.Default__GameplayStatics";
const MAX_LOCAL_EFFECT_DISTANCE: f64 = 10_000_000.0;
const MAX_UNATTENUATED_SOUND_DISTANCE: f32 = 6_000.0;

#[derive(Debug, Default)]
pub(crate) struct RemoteEffects {
    death_system: Object,
    library: Object,
    explosion_sound: Object,
    gameplay_statics: Object,
}

impl RemoteEffects {
    /// Plays the cooked death burst at an authoritative absolute world pose.
    ///
    /// `absolute_position` comes from the remote player's accepted transform.
    /// `world_origin` converts the replicated absolute coordinate to the
    /// currently loaded Unreal world before the engine creates the emitter.
    pub(crate) fn play_death(
        &mut self,
        world: Object,
        absolute_position: [f64; 3],
        rotation: [f32; 3],
        world_origin: [i32; 3],
        listener_location: Option<[f32; 3]>,
    ) -> bool {
        let Some(location) = effect_location(absolute_position, world_origin) else {
            return false;
        };
        if !world.valid() || !rotation.iter().all(|value| value.is_finite()) {
            return false;
        }
        if !self.death_system.valid() {
            self.death_system = load_asset(DEATH_EFFECT_ASSET);
        }
        if !self.library.valid() {
            self.library = find(NIAGARA_LIBRARY);
        }
        if !self.death_system.valid() || !self.library.valid() {
            return false;
        }

        // These are the exact optional values used by the cooked newCar
        // Blueprint call to NiagaraFunctionLibrary::SpawnSystemAtLocation.
        let spawned = self.library.invoke(
            "SpawnSystemAtLocation",
            &[
                Arg::object("WorldContextObject", world),
                Arg::object("SystemTemplate", self.death_system),
                Arg::vec3("Location", location),
                Arg::rot3("Rotation", rotation),
                Arg::vec3("Scale", [1.0, 1.0, 1.0]),
                Arg::bool("bAutoDestroy", true),
                Arg::bool("bAutoActivate", true),
                Arg::int("PoolingMethod", 0),
                Arg::bool("bPreCullCheck", true),
            ],
        );
        self.play_explosion_sound(world, location, rotation, listener_location);
        spawned
    }

    /// Drops weak caches after map travel. The next received remote death
    /// resolves the pinned assets again on the game thread.
    pub(crate) fn reset(&mut self) {
        self.death_system = Object::default();
        self.library = Object::default();
        self.explosion_sound = Object::default();
        self.gameplay_statics = Object::default();
    }

    fn play_explosion_sound(
        &mut self,
        world: Object,
        location: [f32; 3],
        rotation: [f32; 3],
        listener_location: Option<[f32; 3]>,
    ) {
        let Some(volume) = sound_volume(location, listener_location) else {
            return;
        };
        if !self.explosion_sound.valid() {
            self.explosion_sound = load_asset(EXPLOSION_SOUND_ASSET);
        }
        if !self.gameplay_statics.valid() {
            self.gameplay_statics = find(GAMEPLAY_STATICS);
        }
        if !self.explosion_sound.valid() || !self.gameplay_statics.valid() {
            return;
        }

        // The cue has no SoundAttenuation asset. The caller-side distance
        // curve bounds an otherwise global location sound before this exact
        // GameplayStatics call creates its auto-destroying audio component.
        let _ = self.gameplay_statics.invoke(
            "SpawnSoundAtLocation",
            &[
                Arg::object("WorldContextObject", world),
                Arg::object("Sound", self.explosion_sound),
                Arg::vec3("Location", location),
                Arg::rot3("Rotation", rotation),
                Arg::float("VolumeMultiplier", volume),
                Arg::float("PitchMultiplier", 1.0),
                Arg::float("StartTime", 0.0),
                Arg::object("AttenuationSettings", Object::default()),
                Arg::object("ConcurrencySettings", Object::default()),
                Arg::bool("bAutoDestroy", true),
            ],
        );
    }
}

fn effect_location(absolute_position: [f64; 3], world_origin: [i32; 3]) -> Option<[f32; 3]> {
    let location =
        std::array::from_fn(|index| absolute_position[index] - f64::from(world_origin[index]));
    if !location.iter().all(|value| {
        value.is_finite() && value.abs() <= MAX_LOCAL_EFFECT_DISTANCE && (*value as f32).is_finite()
    }) {
        return None;
    }
    Some(location.map(|value| value as f32))
}

fn sound_volume(location: [f32; 3], listener_location: Option<[f32; 3]>) -> Option<f32> {
    let listener = listener_location?;
    if !listener.iter().all(|value| value.is_finite()) {
        return None;
    }
    let distance_squared: f32 = location
        .iter()
        .zip(listener)
        .map(|(effect, camera)| (effect - camera).powi(2))
        .sum();
    let distance = distance_squared.sqrt();
    (distance.is_finite() && distance < MAX_UNATTENUATED_SOUND_DISTANCE)
        .then_some(1.0 - distance / MAX_UNATTENUATED_SOUND_DISTANCE)
}

#[cfg(test)]
#[path = "../../tests/unit/game/remote_effects.rs"]
mod tests;
