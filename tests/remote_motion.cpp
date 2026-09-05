#include "Network/RemoteMotion.hpp"
#include "Network/RemoteContact.hpp"
#include "Network/WheelContact.hpp"
#include "Mod/Game/CosmeticDescriptor.hpp"
#include "Mod/Game/LevelPhase.hpp"
#include <cmath>
#include <cstdio>
#include <stdexcept>

void near(double actual, double expected, const char* message)
{
    if (std::abs(actual - expected) > 0.001) throw std::runtime_error(message);
}

int main()
{
    try
    {
        using Wheel = RunwayMP::WheelContact::Wheel;
        using WheelEstimator = RunwayMP::WheelContact::Estimator;
        const auto wheels = [](std::array<double, 3> first) {
            return std::array<Wheel, 4>{{
                {first, 10.0}, {{{first[0] + 10000, first[1] + 10000, first[2]}}, 10.0},
                {{{first[0] + 20000, first[1] + 10000, first[2]}}, 10.0},
                {{{first[0] + 30000, first[1] + 10000, first[2]}}, 10.0}}};
        };
        constexpr double initial_time = 0.0;
        WheelEstimator wheel_contact;
        // Miss, tangent and vertical separation must not create a lateral push.
        wheel_contact.update(wheels({0, 0, 0}), wheels({100, 21, 0}), {1000, 0, 0}, initial_time, true);
        if (wheel_contact.update(wheels({100, 0, 0}), wheels({0, 21, 0}), {1000, 0, 0}, initial_time + .1, true).valid_contact)
            throw std::runtime_error("wheel miss created contact");
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({100, 20, 0}), {1000, 0, 0}, initial_time, true);
        if (wheel_contact.update(wheels({100, 0, 0}), wheels({0, 20, 0}), {1000, 0, 0}, initial_time + .1, true).valid_contact)
            throw std::runtime_error("tangent wheel path created push");
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({100, 0, 21}), {1000, 0, 0}, initial_time, true);
        if (wheel_contact.update(wheels({100, 0, 0}), wheels({0, 0, 21}), {1000, 0, 0}, initial_time + .1, true).valid_contact)
            throw std::runtime_error("vertical wheel miss created contact");
        // Swept paths must catch a one-frame head-on tunnel and return the
        // remote-to-local normal, capped to the gameplay correction limit.
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({100, 0, 0}), {2000, 0, 0}, initial_time, true);
        const auto tunnel = wheel_contact.update(wheels({200, 0, 0}), wheels({-100, 0, 0}), {2000, 0, 0}, initial_time + .1, true);
        if (!tunnel.valid_contact || tunnel.delta_velocity[0] > -299.9f || tunnel.delta_velocity[0] < -300.1f)
            throw std::runtime_error("swept wheel tunnel response was missing or uncapped");
        // Once a legitimate collision is underway, continued overlap while
        // closing must remain responsive; spawn-overlap suppression is not a
        // recurring per-frame gate.
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({50, 0, 0}), {170, 0, 0}, initial_time, true);
        if (!wheel_contact.update(wheels({17, 0, 0}), wheels({20, 0, 0}), {170, 0, 0}, initial_time + .1, true).valid_contact)
            throw std::runtime_error("initial wheel contact was missing");
        if (!wheel_contact.update(wheels({18, 0, 0}), wheels({20, 0, 0}), {200, 0, 0}, initial_time + .2, true).valid_contact)
            throw std::runtime_error("persistent wheel contact was suppressed");
        const auto resting_contact = wheel_contact.update(wheels({18, 0, 0}), wheels({20, 0, 0}),
            {0, 0, 0}, initial_time + .3, true);
        if (!resting_contact.valid_contact || resting_contact.delta_velocity[0] >= 0 ||
            std::abs(resting_contact.delta_velocity[0]) > 60)
            throw std::runtime_error("resting wheel overlap lost bounded separation");
        // A separating deep overlap cannot mask another wheel still closing.
        wheel_contact.reset();
        auto local_pair = wheels({0, 0, 0});
        auto remote_pair = wheels({50, 0, 0});
        std::array<std::array<double, 3>, 4> point_velocities{{{100, 0, 0}, {100, 0, 0}, {0, 0, 0}, {0, 0, 0}}};
        wheel_contact.update_with_velocities(local_pair, remote_pair, point_velocities, 1.0, true);
        remote_pair[0].center[0] -= 45;
        remote_pair[1].center[0] -= 35;
        wheel_contact.update_with_velocities(local_pair, remote_pair, point_velocities, 1.1, true);
        point_velocities[0] = {-100, 0, 0};
        point_velocities[1] = {100, 0, 0};
        const auto second_wheel = wheel_contact.update_with_velocities(local_pair, remote_pair, point_velocities, 1.2, true);
        if (!second_wheel.valid_contact || second_wheel.delta_velocity[0] >= 0)
            throw std::runtime_error("separating wheel masked a closing wheel");
        // Existing overlap while separating must never manufacture a push.
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({10, 0, 0}), {0, 0, 0}, initial_time, true);
        const auto separating = wheel_contact.update(wheels({0, 0, 0}), wheels({15, 0, 0}), {0, 0, 0}, initial_time + .1, true);
        if (separating.valid_contact || std::abs(separating.delta_velocity[0]) > .001f)
            throw std::runtime_error("separating wheel overlap created response");
        // Teleports reset the estimator and require another warmup sample.
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({100, 0, 0}), {0, 0, 0}, initial_time, true);
        if (wheel_contact.update(wheels({0, 0, 0}), wheels({10000, 0, 0}), {0, 0, 0}, initial_time + .1, true).valid_contact)
            throw std::runtime_error("wheel teleport did not reset contact");
        if (wheel_contact.update(wheels({0, 0, 0}), wheels({10, 0, 0}), {0, 0, 0}, initial_time + .2, true).valid_contact)
            throw std::runtime_error("wheel contact skipped post-reset warmup");

        // Coincident spawn centers have no normal, but must retain overlap
        // suppression until the cars actually separate.
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({0, 0, 0}), {0, 0, 0}, 2.0, true);
        wheel_contact.update(wheels({0, 0, 0}), wheels({0, 0, 0}), {0, 0, 0}, 2.1, true);
        if (wheel_contact.update(wheels({0, 0, 0}), wheels({5, 0, 0}), {100, 0, 0}, 2.2, true).valid_contact)
            throw std::runtime_error("coincident spawn cleared overlap guard prematurely");
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({50, 0, 0}), {100, 0, 0}, 3.0, true);
        if (wheel_contact.update(wheels({10, 0, 0}), wheels({20, 0, 0}), {100, 0, 0}, 3.1, false).valid_contact ||
            wheel_contact.update(wheels({10, 0, 0}), wheels({20, 0, 0}), {100, 0, 0}, 3.2, true).valid_contact)
            throw std::runtime_error("disabled wheel contact did not reset warmup");
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({50, 0, 0}), {100, 0, 0}, 4.0, true);
        auto changed_wheels = wheels({20, 0, 0}); changed_wheels[0].radius = 15;
        if (wheel_contact.update(wheels({10, 0, 0}), changed_wheels, {100, 0, 0}, 4.1, true).valid_contact)
            throw std::runtime_error("cosmetic radius change generated wheel contact");
        wheel_contact.reset();
        wheel_contact.update(wheels({0, 0, 0}), wheels({50, 0, 0}), {100, 0, 0}, 5.0, true);
        if (wheel_contact.update(wheels({10, 0, 0}), wheels({20, 0, 0}), {100, 0, 0}, 5.5, true).valid_contact)
            throw std::runtime_error("stalled wheel frame generated contact");

        RunwayMP::RemoteContact contact;
        const std::array<double, 3> local{0, 0, 0};
        const std::array<double, 3> far{1000, 0, 0};
        if (contact.update(far, local, 0, true)) throw std::runtime_error("spawn contact armed immediately");
        for (int i = 1; i <= 10; ++i) contact.update(far, local, i * .1, true);
        if (!contact.update({300, 0, 0}, local, 1.1, true)) throw std::runtime_error("armed contact vanished at impact");
        if (contact.update({100, 0, 0}, local, 1.2, false)) throw std::runtime_error("inactive peer remained solid");
        for (int i = 13; i <= 24; ++i)
            if (contact.update({100, 0, 0}, local, i * .1, true)) throw std::runtime_error("overlapping spawn became solid");
        if (!contact.update(far, local, 2.5, true)) throw std::runtime_error("separated spawn never armed");
        if (contact.update({10000, 0, 0}, local, 2.6, true)) throw std::runtime_error("teleported proxy remained solid");
        for (int i = 27; i <= 37; ++i) contact.update(far, local, i * .1, true);
        if (contact.update(far, local, 4.5, true)) throw std::runtime_error("stalled proxy remained solid");
        contact.reset();
        for (int i = 0; i < 12; ++i) contact.update(far, local, i * .1, true);
        if (contact.update({100, 0, 0}, local, 1.116, true)) throw std::runtime_error("fast correction created a physical slam");
        near(RunwayMP::piston_phase(0, 0.5, 0), 0, "piston must start retracted");
        near(RunwayMP::piston_phase(2, 0.5, 0), 1, "piston must fully extend at half cycle");
        near(RunwayMP::piston_phase(3, 0.5, 0), .5, "piston must retract on second half");
        near(RunwayMP::piston_phase(4, 0.5, 0), 0, "piston phase must wrap at full cycle");
        near(RunwayMP::piston_phase(1, 0.5, .2), .7, "authored piston offset must be preserved");
        near(RunwayMP::piston_phase(1, 0, 0), -1, "invalid speed must fall back to native motion");
        near(RunwayMP::piston_phase(-1, .5, 0), -1, "missing server clock must not override motion");
        near(RunwayMP::rotor_phase(1, .5, .2), .7, "rotor authored speed and offset must be preserved");
        near(RunwayMP::rotor_phase(2, .5, .2), .2, "rotor phase must wrap before applying offset");
        near(RunwayMP::rotor_phase(1.8, .5, .4), 1.3, "rotor must preserve native alpha beyond one");
        near(RunwayMP::rotor_phase(0, .5, -.2), -.2, "negative authored rotor offset is valid");
        near(RunwayMP::rotor_phase(1, 0, .2), -1, "invalid rotor speed must fall back to native motion");
        RunwayMP::RemoteMotion motion;
        PlayerPacket packet{};
        packet.animation.flags = 1;
        packet.animation.wheel_spin[0] = 350;
        packet.animation.wheel_z[0] = 0;
        packet.animation.wheel_z[4] = 2;
        packet.animation.wheel_steer = 179;
        packet.pos_x = 100; packet.yaw = 179; packet.progress = .2f;
        motion.push(packet, 1.0);
        packet.animation.flags = 5;
        packet.animation.wheel_spin[0] = 10;
        packet.animation.wheel_z[0] = 8;
        packet.animation.wheel_z[4] = 6;
        packet.animation.wheel_steer = -179;
        packet.pos_x = 200; packet.yaw = -179; packet.progress = .4f;
        motion.push(packet, 1.1);
        auto pose = motion.sample(1.15);
        near(pose.position[0], 150, "rendering should interpolate buffered snapshots");
        near(pose.rotation[1], 180, "rotation must take short path across 180 degrees");
        near(pose.progress, .3, "bar must use the same interpolation as the car");
        near(pose.animation.wheel_spin[0], 360, "wheel rotation must wrap without reversing a full turn");
        near(pose.animation.wheel_z[0], 4, "suspension must share body interpolation time");
        near(pose.animation.wheel_z[4], 4, "fifth suspension offset must be preserved");
        near(pose.animation.wheel_steer, 180, "steering must take the short wrap path");
        near(pose.animation.flags, 1, "boost must not start ahead of its delayed body sample");
        near(motion.sample(1.3).animation.flags, 5, "boost state did not advance with body sample");
        near(motion.sample(10).position[0], 200, "packet loss must hold position");

        // Equivalent absolute pose after a sender-origin shift stays smooth.
        packet.origin_x = 100000; packet.pos_x = -99700;
        motion.push(packet, 1.2);
        near(motion.sample(1.25).position[0], 250, "origin rebase broke history");

        packet.pos_x = -90000;
        motion.push(packet, 1.3);
        near(motion.sample(1.31).position[0], 10000, "reset must snap instead of crossing the track");
        packet.pos_x = -89900;
        motion.push(packet, 1.3);
        near(motion.sample(1.31).position[0], 10100, "same-tick packet batch was not coalesced");
        packet.pos_x = -89800;
        motion.push(packet, 2.0);
        near(motion.sample(2.01).position[0], 10200, "resume after a gap reused stale interpolation");
        for (int index = 0; index < 100; ++index)
        {
            packet.pos_x = -89800.0f + index;
            motion.push(packet, 3.0); // One ENet drain after a stalled frame.
        }
        near(motion.sample(3.01).position[0], 10299, "stalled frame must keep only newest queued pose");

        // Irregular arrival cadence still produces intermediate positions at
        // render times, rather than repeatedly chasing the newest endpoint.
        RunwayMP::RemoteMotion jitter;
        for (const double time : {0.0, .025, .070, .10, .145, .17})
        {
            packet.origin_x = 0;
            packet.pos_x = static_cast<float>(time * 6000);
            jitter.push(packet, time);
        }
        near(jitter.sample(.205).position[0], 630, "jitter interpolation changed constant speed");
        near(jitter.sample(.215).position[0], 690, "render cadence became packet cadence");
        std::array<std::string_view, 12> fields;
        const std::string appearance = "0.2,0.3,0.4,0.5,0.6,0.7,/Game/vehicles/IMAT_animatedDecal3.IMAT_animatedDecal3,1,1,1,/Game/vehicles/car6/car6.car6,/Game/vehicles/wheels/wheel3.wheel3";
        if (!VehicleVisuals::parse_appearance(appearance, fields)) throw std::runtime_error("native appearance rejected");
        for (const std::string bad : {"nan", "-1", "101", "1 trailing", ""})
            if (VehicleVisuals::parse_appearance(bad + appearance.substr(appearance.find(',')), fields))
                throw std::runtime_error("invalid cosmetic color accepted");
        for (const std::string path : {"/Script/Engine.Actor", "/Game/vehicles/../Other.Other", "/Game/vehicles/car6.car5", "C:/private.file"})
        {
            auto invalid = appearance;
            const auto begin = invalid.find("/Game/vehicles/car6/");
            invalid.replace(begin, invalid.find(',', begin) - begin, path);
            if (VehicleVisuals::parse_appearance(invalid, fields)) throw std::runtime_error("unsafe cosmetic asset path accepted");
        }
        std::puts("Remote motion tests passed.");
        return 0;
    }
    catch (const std::exception& error)
    {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
