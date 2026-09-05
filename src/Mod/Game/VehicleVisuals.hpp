#pragma once

#include "../../Protocol/Packets.hpp"
#include <Unreal/UObject.hpp>
#include <string>
#include <array>

namespace VehicleVisuals
{
bool can_bump(RC::Unreal::UObject* local_car);
bool apply_bump(RC::Unreal::UObject* local_car, const std::array<float, 3>& delta_velocity);
// Called only on the Unreal game thread. These helpers never own the local car.
RunwayProtocol::VehicleAnimation capture_animation(RC::Unreal::UObject* car);
std::string capture_appearance(RC::Unreal::UObject* ghost_manager);
bool apply_appearance(RC::Unreal::UObject* ghost, RC::Unreal::UObject* ghost_manager,
                      const std::string& appearance);
void apply_animation(RC::Unreal::UObject* ghost,
                     const RunwayProtocol::VehicleAnimation& animation, float delta_seconds);
}
