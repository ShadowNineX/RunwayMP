#pragma once
#include <algorithm>
#include <cmath>

namespace RunwayMP
{
// Rotor offset is added after wrapping, unlike the piston's triangle wave.
inline double rotor_phase(double seconds, double speed, double offset)
{
    if (!std::isfinite(seconds) || seconds < 0 || !std::isfinite(speed) ||
        speed <= 0 || speed > 1000 || !std::isfinite(offset)) return -1;
    return std::fmod(seconds, 1.0 / speed) * speed + offset;
}

// Matches piston.calculateNewAlpha: a triangular wave driven by speed and
// offset, with one extension/retraction cycle every 2 / speed seconds.
inline double piston_phase(double seconds, double speed, double offset)
{
    if (!std::isfinite(seconds) || seconds < 0 || !std::isfinite(speed) ||
        speed <= 0 || speed > 1000 || !std::isfinite(offset)) return -1;
    const double cycles = seconds * speed + offset;
    const double fraction = std::fmod(cycles, 1.0);
    const bool extending = std::fmod(std::floor(cycles), 2.0) == 0;
    return std::clamp(extending ? fraction : 1.0 - fraction, 0.0, 1.0);
}
}
