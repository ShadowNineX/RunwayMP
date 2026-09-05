#pragma once
#include <array>
#include <cmath>

namespace RunwayMP
{
// Contact uses the rendered car's timeline. Do not turn an overlapping spawn
// or a teleported/stalled proxy into a kinematic wall inside the local chassis.
class RemoteContact
{
    std::array<double, 3> m_previous{};
    double m_previous_time{-1};
    double m_stable_since{-1};
    bool m_enabled{};
public:
    void reset() { *this = {}; }
    bool update(const std::array<double, 3>& remote, const std::array<double, 3>& local,
                double now, bool eligible)
    {
        double step_squared = 0;
        for (size_t axis = 0; axis < 3; ++axis)
        {
            if (!std::isfinite(remote[axis]) || !std::isfinite(local[axis]) || !std::isfinite(now))
            { reset(); return false; }
            const double step = remote[axis] - m_previous[axis];
            step_squared += step * step;
        }
        const double dt = now - m_previous_time;
        const double allowed_step = 18000.0 * dt + 100.0;
        const double previous_dx = m_previous[0] - local[0], previous_dy = m_previous[1] - local[1];
        const double current_dx = remote[0] - local[0], current_dy = remote[1] - local[1];
        const bool correction_into_car = step_squared > 200.0 * 200.0 &&
            previous_dx * previous_dx + previous_dy * previous_dy > 600.0 * 600.0 &&
            current_dx * current_dx + current_dy * current_dy < 120.0 * 120.0 &&
            std::abs(remote[2] - local[2]) < 300.0;
        const bool discontinuity = m_previous_time < 0 || dt <= 0 || dt > .2 ||
            step_squared > allowed_step * allowed_step || correction_into_car;
        m_previous = remote;
        m_previous_time = now;
        if (!eligible || discontinuity)
        {
            m_stable_since = -1;
            m_enabled = false;
            return false;
        }
        if (m_stable_since < 0) m_stable_since = now;
        if (now - m_stable_since < .75) return false;
        const double dx = remote[0] - local[0], dy = remote[1] - local[1];
        const bool overlapping_spawn = dx * dx + dy * dy < 600.0 * 600.0 &&
            std::abs(remote[2] - local[2]) < 300.0;
        if (!m_enabled && overlapping_spawn) return false;
        m_enabled = true;
        return true;
    }
};
}
