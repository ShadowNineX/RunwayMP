#pragma once

#include "../Protocol/Packets.hpp"
#include <algorithm>
#include <array>
#include <cmath>
#include <deque>

namespace RunwayMP
{
struct RemotePose
{
    // Absolute coordinates keep both sender and receiver origin shifts out
    // of the interpolation history. Subtract the local origin when rendering.
    std::array<double, 3> position{};
    std::array<double, 3> rotation{};
    float progress{-1.0f};
    RunwayProtocol::VehicleAnimation animation{};
};

class RemoteMotion
{
    struct Sample { double time; RemotePose pose; };
    std::deque<Sample> m_samples;

public:
    static constexpr double Delay = 0.1;

    void push(const PlayerPacket& packet, double received_at)
    {
        RemotePose pose{{double(packet.origin_x) + packet.pos_x,
                         double(packet.origin_y) + packet.pos_y,
                         double(packet.origin_z) + packet.pos_z},
                        {packet.pitch, packet.yaw, packet.roll}, packet.progress, packet.animation};
        if (!m_samples.empty())
        {
            const auto& previous = m_samples.back();
            double distance_squared = 0;
            for (size_t i = 0; i < 3; ++i)
                distance_squared += std::pow(pose.position[i] - previous.pose.position[i], 2);
            // Respawns/teleports and long gaps must not sweep a ghost through
            // the track from its previous position.
            if (distance_squared > 2500.0 * 2500.0 || received_at - previous.time > 0.5)
                m_samples.clear();
            else if (received_at <= previous.time)
            {
                m_samples.back().pose = pose;
                return;
            }
        }
        m_samples.push_back({received_at, pose});
        while (m_samples.size() > 32)
            m_samples.pop_front();
    }

    RemotePose sample(double now) const
    {
        if (m_samples.empty()) return {};
        const double target = now - Delay;
        if (target <= m_samples.front().time) return m_samples.front().pose;
        for (size_t index = 1; index < m_samples.size(); ++index)
        {
            const auto& next = m_samples[index];
            if (next.time < target) continue;
            const auto& previous = m_samples[index - 1];
            const double alpha = std::clamp((target - previous.time) /
                                             (next.time - previous.time), 0.0, 1.0);
            RemotePose result{};
            for (size_t axis = 0; axis < 3; ++axis)
            {
                result.position[axis] = std::lerp(previous.pose.position[axis], next.pose.position[axis], alpha);
                result.rotation[axis] = previous.pose.rotation[axis] +
                    std::remainder(next.pose.rotation[axis] - previous.pose.rotation[axis], 360.0) * alpha;
            }
            result.progress = previous.pose.progress < 0 || next.pose.progress < 0
                ? next.pose.progress
                : static_cast<float>(std::lerp(previous.pose.progress, next.pose.progress, alpha));
            result.animation = previous.pose.animation;
            const auto& a = previous.pose.animation;
            const auto& b = next.pose.animation;
            if ((a.flags & 1u) && (b.flags & 1u))
            {
                for (size_t index = 0; index < 5; ++index)
                    result.animation.wheel_z[index] = static_cast<float>(std::lerp(a.wheel_z[index], b.wheel_z[index], alpha));
                for (size_t wheel = 0; wheel < 4; ++wheel)
                {
                    result.animation.wheel_hover[wheel] = static_cast<float>(std::lerp(a.wheel_hover[wheel], b.wheel_hover[wheel], alpha));
                    result.animation.wheel_spin[wheel] = a.wheel_spin[wheel] +
                        static_cast<float>(std::remainder(b.wheel_spin[wheel] - a.wheel_spin[wheel], 360.0) * alpha);
                }
                const auto angle = [alpha](float from, float to) {
                    return from + static_cast<float>(std::remainder(to - from, 360.0) * alpha);
                };
                result.animation.wheel_steer = angle(a.wheel_steer, b.wheel_steer);
                result.animation.drift_lift = static_cast<float>(std::lerp(a.drift_lift, b.drift_lift, alpha));
                result.animation.drift_bounce = static_cast<float>(std::lerp(a.drift_bounce, b.drift_bounce, alpha));
                result.animation.body_roll = angle(a.body_roll, b.body_roll);
                result.animation.body_pitch = angle(a.body_pitch, b.body_pitch);
            }
            // Discrete effects follow the same delayed timeline as the body.
            if (alpha >= 1.0) result.animation = b;
            return result;
        }
        // Hold the last known pose on packet loss; never drive through missing
        // geometry using unbounded velocity extrapolation.
        return m_samples.back().pose;
    }
};
}
