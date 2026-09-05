#pragma once

#include <cmath>
#include <cstdint>

namespace RunwayMP
{
constexpr float MaxLocalPositionCm = 100000000.0f;
constexpr double MaxAbsolutePositionCm = 2200000000.0;
constexpr float MaxAngleDegrees = 360000.0f;

inline bool valid_transform_component(int32_t origin, float local_position, float angle)
{
    return std::isfinite(local_position) && std::isfinite(angle) &&
           std::fabs(local_position) <= MaxLocalPositionCm &&
           std::fabs(angle) <= MaxAngleDegrees &&
           std::fabs(static_cast<double>(origin) + static_cast<double>(local_position)) <= MaxAbsolutePositionCm;
}

inline bool valid_transform(int32_t origin_x, int32_t origin_y, int32_t origin_z,
                            float x, float y, float z, float pitch, float yaw, float roll)
{
    return valid_transform_component(origin_x, x, pitch) &&
           valid_transform_component(origin_y, y, yaw) &&
           valid_transform_component(origin_z, z, roll);
}
} // namespace RunwayMP
