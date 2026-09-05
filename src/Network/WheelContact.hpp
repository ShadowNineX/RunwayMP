#pragma once

#include <algorithm>
#include <array>
#include <cmath>

namespace RunwayMP::WheelContact
{
struct Wheel
{
    std::array<double, 3> center{};
    double radius{};
};

struct Result
{
    std::array<float, 3> delta_velocity{};
    bool valid_contact{};
};

// Per remote player. This is deliberately pure geometry: Unreal determines
// which wheel components exist and applies the returned local-car correction.
class Estimator
{
    std::array<Wheel, 4> m_previous_local{};
    std::array<Wheel, 4> m_previous_remote{};
    double m_previous_time{-1.0};
    bool m_has_previous{};
    bool m_spawn_overlapping{};

    static constexpr double MaximumRadius = 1000.0;
    static constexpr double MaximumStep = 2500.0;
    static constexpr double MaximumSpeed = 30000.0;
    static constexpr double MaximumResponse = 300.0;

    static bool finite(const std::array<double, 3>& value)
    {
        return std::isfinite(value[0]) && std::isfinite(value[1]) && std::isfinite(value[2]);
    }

    static std::array<double, 3> subtract(const std::array<double, 3>& a,
                                          const std::array<double, 3>& b)
    {
        return {a[0] - b[0], a[1] - b[1], a[2] - b[2]};
    }

    static double dot(const std::array<double, 3>& a, const std::array<double, 3>& b)
    {
        return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    }

    static std::array<double, 3> scaled(const std::array<double, 3>& value, double scalar)
    {
        return {value[0] * scalar, value[1] * scalar, value[2] * scalar};
    }

    static bool normal(const std::array<double, 3>& offset, std::array<double, 3>& result,
                       double& length)
    {
        const double length_squared = dot(offset, offset);
        if (!std::isfinite(length_squared) || length_squared <= 1e-8) return false;
        length = std::sqrt(length_squared);
        result = scaled(offset, 1.0 / length);
        return finite(result);
    }

    static bool valid(const std::array<Wheel, 4>& wheels)
    {
        for (const auto& wheel : wheels)
            if (!finite(wheel.center) || !std::isfinite(wheel.radius) ||
                wheel.radius <= 0.0 || wheel.radius > MaximumRadius) return false;
        return true;
    }

    static bool overlapping(const std::array<Wheel, 4>& local,
                            const std::array<Wheel, 4>& remote)
    {
        for (const auto& local_wheel : local)
            for (const auto& remote_wheel : remote)
            {
                const auto offset = subtract(local_wheel.center, remote_wheel.center);
                const double radius = local_wheel.radius + remote_wheel.radius;
                if (dot(offset, offset) < radius * radius) return true;
            }
        return false;
    }

    void capture(const std::array<Wheel, 4>& local, const std::array<Wheel, 4>& remote,
                 double now)
    {
        m_previous_local = local;
        m_previous_remote = remote;
        m_previous_time = now;
        m_has_previous = true;
    }

public:
    void reset() { *this = {}; }

    Result update(const std::array<Wheel, 4>& local, const std::array<Wheel, 4>& remote,
                  const std::array<double, 3>& local_velocity, double now,
                  bool eligible)
    {
        return update_with_velocities(local, remote,
            {local_velocity, local_velocity, local_velocity, local_velocity}, now, eligible);
    }

    Result update_with_velocities(const std::array<Wheel, 4>& local, const std::array<Wheel, 4>& remote,
                  const std::array<std::array<double, 3>, 4>& local_velocities, double now,
                  bool eligible)
    {
        if (!eligible || !valid(local) || !valid(remote) || !std::isfinite(now) ||
            !std::all_of(local_velocities.begin(), local_velocities.end(),
                [](const auto& velocity) { return finite(velocity); }))
        {
            reset();
            return {};
        }
        if (!m_has_previous)
        {
            capture(local, remote, now);
            m_spawn_overlapping = overlapping(local, remote);
            return {}; // one-frame warmup also prevents spawn overlap pushes
        }
        const double dt = now - m_previous_time;
        if (!std::isfinite(dt) || dt <= 0.0 || dt > .2)
        {
            reset();
            return {};
        }

        for (size_t index = 0; index < 4; ++index)
        {
            // Cosmetic mesh swaps can change wheel extents. Do not sweep an
            // old radius through the new wheel shape.
            if (std::abs(local[index].radius - m_previous_local[index].radius) > .001 ||
                std::abs(remote[index].radius - m_previous_remote[index].radius) > .001)
            {
                reset();
                return {};
            }
            const auto local_step = subtract(local[index].center, m_previous_local[index].center);
            const auto remote_step = subtract(remote[index].center, m_previous_remote[index].center);
            if (dot(local_step, local_step) > MaximumStep * MaximumStep ||
                dot(remote_step, remote_step) > MaximumStep * MaximumStep ||
                std::sqrt(dot(local_step, local_step)) / dt > MaximumSpeed ||
                std::sqrt(dot(remote_step, remote_step)) / dt > MaximumSpeed)
            {
                reset();
                return {};
            }
        }

        // Prefer an entry point on the swept paths. If nothing entered during
        // this frame, retain the deepest current overlap for gentle recovery.
        bool have_swept{};
        bool have_overlap{};
        double earliest_t{2.0};
        double deepest_penetration{};
        std::array<double, 3> chosen_normal{}; // remote -> local
        double chosen_penetration{};
        size_t chosen_remote_index{};
        size_t chosen_local_index{};
        bool currently_overlapping{};
        const auto can_respond = [&](size_t local_index, size_t remote_index,
                                     const std::array<double, 3>& direction, double penetration) {
            const auto remote_velocity = scaled(subtract(remote[remote_index].center,
                m_previous_remote[remote_index].center), 1.0 / dt);
            const double closing = -dot(subtract(local_velocities[local_index], remote_velocity), direction);
            return std::isfinite(closing) && closing >= 0 &&
                closing + std::min(60.0, std::max(0.0, penetration) * 2.0) > 1e-6;
        };

        for (size_t local_index = 0; local_index < 4; ++local_index)
            for (size_t remote_index = 0; remote_index < 4; ++remote_index)
            {
                const double radius = local[local_index].radius + remote[remote_index].radius;
                const auto start = subtract(m_previous_local[local_index].center,
                                            m_previous_remote[remote_index].center);
                const auto local_step = subtract(local[local_index].center,
                                                 m_previous_local[local_index].center);
                const auto remote_step = subtract(remote[remote_index].center,
                                                  m_previous_remote[remote_index].center);
                const auto relative_step = subtract(local_step, remote_step);
                const double a = dot(relative_step, relative_step);
                const double b = dot(start, relative_step);
                const double c = dot(start, start) - radius * radius;
                if (c > 0.0 && a > 1e-8)
                {
                    const double discriminant = b * b - a * c;
                    if (discriminant >= 0.0)
                    {
                        const double entry = (-b - std::sqrt(discriminant)) / a;
                        if (entry >= 0.0 && entry <= 1.0 && entry < earliest_t)
                        {
                            const std::array<double, 3> at_entry{
                                start[0] + relative_step[0] * entry,
                                start[1] + relative_step[1] * entry,
                                start[2] + relative_step[2] * entry};
                            double ignored_length{};
                            std::array<double, 3> entry_normal{};
                            if (normal(at_entry, entry_normal, ignored_length) &&
                                can_respond(local_index, remote_index, entry_normal, 0))
                            {
                                earliest_t = entry;
                                chosen_normal = entry_normal;
                                chosen_penetration = 0.0;
                                chosen_remote_index = remote_index;
                                chosen_local_index = local_index;
                                have_swept = true;
                            }
                        }
                    }
                }

                const auto current = subtract(local[local_index].center, remote[remote_index].center);
                if (dot(current, current) < radius * radius) currently_overlapping = true;
                double distance{};
                std::array<double, 3> current_normal{};
                if (normal(current, current_normal, distance) && distance < radius)
                {
                    const double penetration = radius - distance;
                    if (!have_swept && (!have_overlap || penetration > deepest_penetration) &&
                        can_respond(local_index, remote_index, current_normal, penetration))
                    {
                        deepest_penetration = penetration;
                        chosen_penetration = penetration;
                        chosen_normal = current_normal;
                        chosen_remote_index = remote_index;
                        chosen_local_index = local_index;
                        have_overlap = true;
                    }
                }
            }

        const bool suppress_spawn_overlap = m_spawn_overlapping && currently_overlapping && !have_swept;
        if (!currently_overlapping) m_spawn_overlapping = false;
        if ((!have_swept && !have_overlap) || suppress_spawn_overlap)
        {
            capture(local, remote, now);
            return {};
        }

        // Remote velocity is taken from the selected wheel's swept path only
        // through the collision normal. For force direction use the current
        // local chassis velocity at this wheel, including angular motion.
        // Find the remote wheel velocity consistent with the selected normal.
        const auto remote_step = subtract(remote[chosen_remote_index].center,
                                          m_previous_remote[chosen_remote_index].center);
        const auto remote_velocity = scaled(remote_step, 1.0 / dt);
        const double closing = -dot(subtract(local_velocities[chosen_local_index], remote_velocity), chosen_normal);
        capture(local, remote, now);
        if (!std::isfinite(closing) || closing < 0.0) return {};
        const double bias = std::min(60.0, std::max(0.0, chosen_penetration) * 2.0);
        const double magnitude = std::min(MaximumResponse, closing + bias);
        if (!std::isfinite(magnitude) || magnitude <= 0.0) return {};
        Result result{};
        result.valid_contact = true;
        for (size_t axis = 0; axis < 3; ++axis)
            result.delta_velocity[axis] = static_cast<float>(chosen_normal[axis] * magnitude);
        return result;
    }
};
}
