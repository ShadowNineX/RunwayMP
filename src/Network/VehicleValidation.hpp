#pragma once

#include "../Protocol/Packets.hpp"

#include <cmath>
#include <string_view>

namespace RunwayMP
{
constexpr uint32_t VehicleAnimationFlags = 0x1Fu; // Bit 4: live car eligible for bumps.

inline bool valid_vehicle_animation(const RunwayProtocol::VehicleAnimation& animation)
{
    for (size_t index = 0; index < 5; ++index)
        if (!std::isfinite(animation.wheel_z[index]) || std::fabs(animation.wheel_z[index]) > 1000.0f) return false;
    for (size_t index = 0; index < 4; ++index) {
        if (
            !std::isfinite(animation.wheel_spin[index]) || std::fabs(animation.wheel_spin[index]) > 360.0f ||
            !std::isfinite(animation.wheel_hover[index]) || animation.wheel_hover[index] < 0.0f || animation.wheel_hover[index] > 1.0f)
            return false;
    }
    return std::isfinite(animation.wheel_steer) && std::fabs(animation.wheel_steer) <= 360.0f &&
           std::isfinite(animation.drift_lift) && std::fabs(animation.drift_lift) <= 1000.0f &&
           std::isfinite(animation.drift_bounce) && std::fabs(animation.drift_bounce) <= 1000.0f &&
           std::isfinite(animation.body_roll) && std::fabs(animation.body_roll) <= 360.0f &&
           std::isfinite(animation.body_pitch) && std::fabs(animation.body_pitch) <= 360.0f &&
           (animation.flags & ~VehicleAnimationFlags) == 0;
}

inline bool valid_appearance(std::string_view appearance)
{
    if (appearance.empty() || appearance.size() > 1024) return false;
    for (size_t index = 0; index < appearance.size();) {
        const auto byte = static_cast<unsigned char>(appearance[index]);
        if (byte < 0x20 || byte == 0x7f) return false;
        size_t continuation = 0;
        if (byte < 0x80) { ++index; continue; }
        if (byte >= 0xc2 && byte <= 0xdf) continuation = 1;
        else if (byte >= 0xe0 && byte <= 0xef) continuation = 2;
        else if (byte >= 0xf0 && byte <= 0xf4) continuation = 3;
        else return false;
        if (index + continuation >= appearance.size()) return false;
        const auto second = static_cast<unsigned char>(appearance[index + 1]);
        if ((byte == 0xe0 && second < 0xa0) || (byte == 0xed && second >= 0xa0) ||
            (byte == 0xf0 && second < 0x90) || (byte == 0xf4 && second > 0x8f)) return false;
        for (size_t next = 1; next <= continuation; ++next)
            if ((static_cast<unsigned char>(appearance[index + next]) & 0xc0) != 0x80) return false;
        const uint32_t codepoint = continuation == 1 ? ((byte & 0x1f) << 6) | (static_cast<unsigned char>(appearance[index + 1]) & 0x3f) :
            continuation == 2 ? ((byte & 0x0f) << 12) | ((static_cast<unsigned char>(appearance[index + 1]) & 0x3f) << 6) | (static_cast<unsigned char>(appearance[index + 2]) & 0x3f) :
            ((byte & 0x07) << 18) | ((static_cast<unsigned char>(appearance[index + 1]) & 0x3f) << 12) | ((static_cast<unsigned char>(appearance[index + 2]) & 0x3f) << 6) | (static_cast<unsigned char>(appearance[index + 3]) & 0x3f);
        if (codepoint < 0x20 || codepoint == 0x7f || (codepoint >= 0xd800 && codepoint <= 0xdfff) || codepoint > 0x10ffff) return false;
        index += continuation + 1;
    }
    return true;
}
} // namespace RunwayMP
