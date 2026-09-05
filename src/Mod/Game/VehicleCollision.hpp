#pragma once

#include <Unreal/UObject.hpp>
#include <Unreal/FWeakObjectPtr.hpp>
#include <cstdint>
#include "../../Network/WheelContact.hpp"

// Collision is intentionally asymmetric: the local newCar remains the only
// simulated body.  A remote ghost is a kinematic PhysicsOnly Vehicle body
// which can block it, but never receives game physics or moves itself.
namespace VehicleCollision
{
// Read-only snapshots of the animated visual wheels and simulated chassis.
// Wheel contact never enables physics on the local visual components.
bool capture_wheels(RC::Unreal::UObject* car,
    std::array<RunwayMP::WheelContact::Wheel, 4>& wheels);
bool wheel_velocities(RC::Unreal::UObject* car,
    const std::array<RunwayMP::WheelContact::Wheel, 4>& wheels,
    std::array<std::array<double, 3>, 4>& velocities);
class LocalSettings
{
public:
    // Captures the local mesh's Vehicle response once, then enables the
    // minimum local-side state needed for a kinematic Vehicle ghost to block
    // it. Missing reflected fields fail closed.
    bool enable_local(RC::Unreal::UObject* car);
    void restore_local();

private:
    RC::Unreal::FWeakObjectPtr m_mesh;
    uint8_t m_vehicle_response{};
    bool m_captured{};
    bool m_changed{};
};

// Applies collision only to ghost.Mesh and its four owned visual wheel
// components. It never reads or changes carRef. The remote mesh uses the
// local car's physics asset so its chassis has the same collision bodies as
// the vehicle the local player is driving.
bool configure_remote(RC::Unreal::UObject* ghost, RC::Unreal::UObject* local_car);

// The caller uses this only at remote spawn/despawn/eligibility transitions.
// Disabled means actor and mesh collision are both off.
bool set_remote_enabled(RC::Unreal::UObject* ghost, bool enabled);
}
