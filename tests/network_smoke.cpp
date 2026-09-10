#include "Network/NetworkManager.hpp"
#include "Network/Endpoint.hpp"
#include "Network/PlayerName.hpp"
#include "Network/TransformValidation.hpp"
#include <algorithm>
#include <array>
#include <chrono>
#include <cstdio>
#include <stdexcept>
#include <thread>
#include <vector>
#include <limits>

void require(bool condition, const char* message) {
    if (!condition) throw std::runtime_error(message);
}

int main(int argc, char** argv) {
    try {
        std::string error;
        require(RunwayMP::valid_player_name("Shadow") && RunwayMP::valid_player_name("Ren\xc3\xa9") &&
                RunwayMP::valid_player_name(std::string(32, 'x')), "valid player name rejected");
        for (const std::string invalid : {std::string{}, std::string("   "), std::string("bad\nname"),
                std::string(33, 'x'), std::string("\xc0\xaf"), std::string("\xed\xa0\x80")})
            require(!RunwayMP::valid_player_name(invalid), "invalid player name accepted");
        require(RunwayMP::validate_endpoint("127.0.0.1", 7777, error), "valid IPv4 rejected");
        require(RunwayMP::validate_endpoint("localhost", 65535, error), "localhost rejected");
        for (const auto* invalid : {"", "127.0.0", "127.0.0.1.2", "256.0.0.1", "a.b.c.d", "1..2.3", "1.2.3.4 ", "1.2.3.-1"})
            require(!RunwayMP::validate_endpoint(invalid, 7777, error), "invalid IPv4 accepted");
        require(!RunwayMP::validate_endpoint("127.0.0.1", 0, error), "zero port accepted");
        require(!RunwayMP::validate_endpoint("127.0.0.1", 65536, error), "oversized port accepted");
        require(RunwayMP::valid_transform(100, -200, 300, 1, -2, 3, 0, 90, -90), "valid transform rejected");
        require(!RunwayMP::valid_transform(0, 0, 0, 100000008.0f, 0, 0, 0, 0, 0), "oversized local position accepted");
        require(!RunwayMP::valid_transform(INT32_MAX, 0, 0, 100000000.0f, 0, 0, 0, 0, 0), "oversized rebased position accepted");
        require(!RunwayMP::valid_transform(0, 0, 0, 0, 0, 0, 0, std::numeric_limits<float>::infinity(), 0), "non-finite angle accepted");
        const auto port = static_cast<uint16_t>(argc > 1 ? std::stoi(argv[1]) : 17777);
        // Opt-in live visual fixture: a second production client follows the
        // host with a visible sideways offset for 90 seconds, then disconnects.
        if (argc > 2 && std::string(argv[2]) == "--visual-peer") {
            NetworkManager peer;
            require(peer.initialize("127.0.0.1", port, argc > 3 ? argv[3] : "Test Driver"), "visual peer connect failed");
            const auto until = GetTickCount64() + 90000;
            uint32_t ready_epoch = 0;
            const std::string fixture_mode = argc > 5 ? argv[5] : "";
            const bool contact_fixture = fixture_mode == "--contact";
            const bool wheel_contact_fixture = fixture_mode == "--wheel-contact";
            uint64_t contact_follow_started = 0;
            uint64_t wheel_follow_started = 0;
            double wheel_lateral_start{};
            bool parked = false;
            std::array<double, 3> parked_position{};
            std::array<float, 3> parked_rotation{};
            if (wheel_contact_fixture) std::puts("Wheel-contact fixture: warming at +1000cm Y, then approaching at 40cm/s to +200cm Y.");
            while (GetTickCount64() < until) {
                peer.update([&](const PlayerPacket& p) {
                    if (p.player_id == peer.get_host_id()) {
                        if (wheel_contact_fixture) {
                            if ((p.animation.flags & 17u) != 17u) {
                                wheel_follow_started = 0;
                                return;
                            }
                            if (!wheel_follow_started) {
                                wheel_follow_started = GetTickCount64();
                                wheel_lateral_start = double(p.origin_y) + p.pos_y;
                            }
                            const auto elapsed_seconds = static_cast<float>(GetTickCount64() - wheel_follow_started) / 1000.0f;
                            const auto lateral_offset = std::max(200.0f, 1000.0f - std::max(0.0f, elapsed_seconds - 4.0f) * 40.0f);
                            peer.send_local_transform(p.map_epoch, p.origin_x, p.origin_y, p.origin_z,
                                p.pos_x, static_cast<float>(wheel_lateral_start + lateral_offset - p.origin_y),
                                p.pos_z, p.pitch, p.yaw, p.roll,
                                p.progress, p.animation);
                            return;
                        }
                        if (contact_fixture) {
                            if ((p.animation.flags & 17u) != 17u && !parked) return;
                            if (!contact_follow_started) contact_follow_started = GetTickCount64();
                            if (!parked) {
                                parked_position = {double(p.origin_x) + p.pos_x + 1800.0,
                                    double(p.origin_y) + p.pos_y, double(p.origin_z) + p.pos_z};
                                parked_rotation = {p.pitch, p.yaw, p.roll};
                                if (GetTickCount64() - contact_follow_started >= 4000) {
                                    parked = true;
                                    std::printf("Contact fixture parked at %.1f %.1f %.1f\n", parked_position[0], parked_position[1], parked_position[2]);
                                    std::fflush(stdout);
                                }
                            }
                            RunwayProtocol::VehicleAnimation still{}; still.flags = 17;
                            peer.send_local_transform(p.map_epoch, p.origin_x, p.origin_y, p.origin_z,
                                static_cast<float>(parked_position[0] - p.origin_x),
                                static_cast<float>(parked_position[1] - p.origin_y),
                                static_cast<float>(parked_position[2] - p.origin_z), parked_rotation[0], parked_rotation[1], parked_rotation[2], -1, still);
                            return;
                        }
                        peer.send_local_transform(p.map_epoch, p.origin_x, p.origin_y, p.origin_z,
                            p.pos_x + (argc > 5 && std::string(argv[5]) == "--ahead" ? 900.0f : 0.0f),
                            p.pos_y + 300.0f, p.pos_z, p.pitch, p.yaw, p.roll,
                            p.progress, p.animation);
                    }
                }, {});
                const auto appearance = argc > 4 ? std::string(argv[4]) : peer.get_player_appearance(peer.get_host_id());
                if (!appearance.empty()) peer.set_appearance(appearance);
                if (peer.has_session() && !peer.get_session_map().empty() && ready_epoch != peer.get_session_epoch()) {
                    ready_epoch = peer.get_session_epoch();
                    contact_follow_started = 0;
                    wheel_follow_started = 0;
                    parked = false;
                    parked_rotation = {};
                    peer.send_local_transform(ready_epoch, 0, 0, 0, 0, 0, -100000, 0, 0, 0);
                }
                std::this_thread::sleep_for(std::chrono::milliseconds(10));
            }
            peer.shutdown();
            std::puts("Visual fixture ended; inspect the game to judge rendering.");
            return 0;
        }
        NetworkManager first, second;
        const std::string appearance = "0.2,0.3,0.4,0.5,0.6,0.7,/Game/vehicles/IMAT_animatedDecal3.IMAT_animatedDecal3,1,1,1,/Game/vehicles/car6/car6.car6,/Game/vehicles/wheels/wheel3.wheel3";
        std::vector<PlayerPacket> received;
        std::vector<PlayerPacket> received_by_second;
        uint32_t left = 0;
        auto pump = [&](int milliseconds) {
            const auto until = GetTickCount64() + milliseconds;
            while (GetTickCount64() < until) {
                first.update([&](const PlayerPacket& packet) { received.push_back(packet); },
                             [&](uint32_t id) { left = id; });
                second.update([&](const PlayerPacket& packet) { received_by_second.push_back(packet); }, {});
                std::this_thread::sleep_for(std::chrono::milliseconds(2));
            }
        };
        require(first.initialize("127.0.0.1", port, "Host Driver"), "first connect start failed");
        for (int i = 0; i < 50 && !first.has_session(); ++i) pump(100);
        first.set_appearance(appearance);
        pump(100);
        require(second.initialize("localhost", port, "Ren\xc3\xa9"), "second connect start failed");
        for (int i = 0; i < 50 && !(first.has_session() && second.has_session()); ++i) pump(100);
        require(first.is_connected() && second.is_connected(), "two clients did not connect");
        pump(100);
        require(first.get_local_player_id() != second.get_local_player_id(), "duplicate identities");
        require(first.get_player_count() == 2 && second.get_player_count() == 2, "roster count wrong");
        require(first.is_host() && !second.is_host(), "first client did not become host");
        require(second.get_player_name(first.get_local_player_id()) == "Host Driver" &&
                first.get_player_name(second.get_local_player_id()) == "Ren\xc3\xa9", "names or late-join name snapshot missing");
        require(second.get_player_appearance(first.get_local_player_id()) == appearance, "late-join appearance snapshot missing");
        second.set_appearance("guest-car"); pump(100);
        require(first.get_player_appearance(second.get_local_player_id()) == "guest-car", "appearance update missing");
        second.set_player_name("Guest Renamed");
        pump(100);
        require(first.get_player_name(second.get_local_player_id()) == "Guest Renamed" &&
                second.get_player_name(first.get_local_player_id()) == "Host Driver", "own-player rename propagation wrong");
        second.set_player_name("bad\nname");
        pump(100);
        require(first.get_player_name(second.get_local_player_id()) == "Guest Renamed", "invalid name accepted");
        require(first.is_deleter_enabled() && first.is_timer_enabled() && !first.is_car_bumps_enabled(),
                "default rules wrong");
        first.set_rules(0);
        pump(200);
        require(!first.is_deleter_enabled() && !second.is_deleter_enabled() &&
                !first.is_timer_enabled() && !second.is_timer_enabled() &&
                !first.is_car_bumps_enabled() && !second.is_car_bumps_enabled(), "free-roam rules not propagated");
        second.set_rules(RunwayProtocol::CarBumpsEnabled);
        pump(100);
        require(!first.is_timer_enabled() && !first.is_car_bumps_enabled(), "non-host changed server rules");
        first.set_rules(1);
        pump(100);
        require(second.is_deleter_enabled() && !second.is_timer_enabled() && !second.is_car_bumps_enabled(),
                "independent timer setting failed");
        first.set_rules(2);
        pump(100);
        require(!second.is_deleter_enabled() && second.is_timer_enabled() && !second.is_car_bumps_enabled(),
                "independent deleter setting failed");
        first.set_rules(RunwayProtocol::CarBumpsEnabled);
        pump(100);
        require(!second.is_deleter_enabled() && !second.is_timer_enabled() && second.is_car_bumps_enabled(),
                "car bumps setting failed");
        first.set_rules(RunwayProtocol::DefaultRules | RunwayProtocol::CarBumpsEnabled);
        pump(100);
        require(second.is_deleter_enabled() && second.is_timer_enabled() && second.is_car_bumps_enabled(),
                "all three server rules not restored");
        first.select_map("level1-01");
        pump(200);
        const auto epoch = first.get_session_epoch();
        require(epoch != 0 && epoch == second.get_session_epoch() && second.get_session_map() == "level1-01",
                "authoritative server map did not arrive");
        // The server derives bit 16 (contact eligibility); clients can request
        // it but cannot keep it through lifecycle, coherence, grace, or rules.
        RunwayProtocol::VehicleAnimation bump_animation{};
        bump_animation.flags = 31;
        received.clear();
        first.send_local_transform(epoch, 0, 0, 0, 0, 0, 0, 0, 0, 0, -1.0f, bump_animation);
        second.send_local_transform(epoch, 0, 0, 0, 100, 0, 0, 0, 0, 0, -1.0f, bump_animation);
        pump(100);
        require(!received.empty() && (received.back().animation.flags & 16u) == 0, "contact eligibility survived initial grace");
        // Keep both samples fresh and coherent through the full grace period.
        // A single frame after a long wait is itself an incoherent respawn.
        received.clear();
        for (int sample = 0; sample < 9; ++sample) {
            first.send_local_transform(epoch, 0, 0, 0, 0, 0, 0, 0, 0, 0, -1.0f, bump_animation);
            second.send_local_transform(epoch, 0, 0, 0, 100, 0, 0, 0, 0, 0, -1.0f, bump_animation);
            pump(100);
        }
        require(!received.empty() && (received.back().animation.flags & 16u) != 0, "contact eligibility missing after coherent grace");
        require(!first.take_car_bumps().empty() && !second.take_car_bumps().empty(),
                "server-issued car bump events not delivered reliably");
        RunwayProtocol::VehicleAnimation inactive_animation{}; inactive_animation.flags = 1;
        received.clear(); second.send_local_transform(epoch, 0, 0, 0, 100, 0, 0, 0, 0, 0, -1.0f, inactive_animation); pump(100);
        require(!received.empty() && (received.back().animation.flags & 16u) == 0, "inactive car retained contact eligibility");
        received.clear(); second.send_local_transform(epoch, 0, 0, 0, 5000, 0, 0, 0, 0, 0, -1.0f, bump_animation); pump(100);
        require(!received.empty() && (received.back().animation.flags & 16u) == 0, "respawn snap retained contact eligibility");
        first.set_rules(RunwayProtocol::DefaultRules); pump(100);
        received.clear(); second.send_local_transform(epoch, 0, 0, 0, 5000, 0, 0, 0, 0, 0, -1.0f, bump_animation); pump(100);
        require(!received.empty() && (received.back().animation.flags & 16u) == 0, "disabled car bumps retained contact eligibility");
        first.set_rules(RunwayProtocol::DefaultRules | RunwayProtocol::CarBumpsEnabled); pump(100);
        received.clear();
        const auto contact_deadline = GetTickCount64() + 3000;
        while (GetTickCount64() < contact_deadline &&
               (received.empty() || (received.back().animation.flags & 16u) == 0)) {
            first.send_local_transform(epoch, 0, 0, 0, 4900, 0, 0, 0, 0, 0, -1.0f, bump_animation);
            second.send_local_transform(epoch, 0, 0, 0, 5000, 0, 0, 0, 0, 0, -1.0f, bump_animation);
            pump(33);
        }
        require(!received.empty() && (received.back().animation.flags & 16u) != 0, "contact eligibility did not return after fresh coherent grace");
        second.select_map("level1-02");
        pump(100);
        require(first.get_session_map() == "level1-01", "non-host changed the server map");
        received_by_second.clear();
        first.send_local_transform(epoch, 0, 0, 0, std::numeric_limits<float>::quiet_NaN(), 2, 3, 0, 0, 0);
        pump(100);
        require(first.is_connected() && received_by_second.empty(), "invalid local transform disconnected or relayed");
        first.send_local_transform(epoch, 0, 0, 0, 1, 2, 3, 0, 0, 0);
        pump(100);
        RunwayProtocol::VehicleAnimation animation{}; animation.wheel_z[0] = 12.0f; animation.wheel_z[4] = 44.0f; animation.wheel_spin[3] = 180.0f; animation.wheel_hover[1] = 0.5f; animation.wheel_steer = 25.0f; animation.body_roll = -10.0f; animation.body_pitch = 15.0f; animation.flags = 3;
        // Pose packets are deliberately unreliable. Stream at the game's send
        // cadence until observed instead of requiring any single datagram.
        received.clear();
        const auto pose_deadline = GetTickCount64() + 2000;
        while (GetTickCount64() < pose_deadline && (received.empty() || received.back().origin_x != 100)) {
            second.send_local_transform(epoch, 100, 200, 300, 12, 34, 56, 10, 20, 30, 0.375f, animation);
            pump(33);
        }
        require(!received.empty(), "same-level transform not relayed");
        const auto& packet = received.back();
        require(packet.player_id == second.get_local_player_id() && packet.origin_x == 100 &&
                packet.pos_y == 34 && packet.yaw == 20 && packet.progress == 0.375f && packet.animation.wheel_z[0] == 12.0f && packet.animation.wheel_z[4] == 44.0f && packet.animation.body_pitch == 15.0f && packet.animation.flags == 3, "wire layout, animation, progress or relay identity wrong");
        PlayerPacket correction{};
        require(!second.take_local_correction(correction), "normal relay produced a local correction");
        received.clear();
        bool corrected = false;
        const auto correction_deadline = GetTickCount64() + 2000;
        while (!corrected && GetTickCount64() < correction_deadline) {
            second.send_local_transform(epoch, 100, 200, 300, 100000, 34, 56, 10, 20, 30, 0.375f, animation);
            pump(33);
            corrected = second.take_local_correction(correction);
        }
        require(received.empty(), "rejected movement reached a remote player");
        require(corrected && correction.player_id == second.get_local_player_id() && correction.map_epoch == epoch &&
                correction.origin_x == 100 && correction.pos_x == 12 && correction.pos_y == 34 &&
                correction.yaw == 20 && correction.progress == 0.375f,
                "reliable own-player correction did not preserve accepted pose");
        require(!first.take_local_correction(correction), "another player's correction moved the receiver");
        // Rebase the sender while preserving the same absolute world position.
        const auto rebase_deadline = GetTickCount64() + 2000;
        while (GetTickCount64() < rebase_deadline && (received.empty() || received.back().origin_x != -100)) {
            second.send_local_transform(epoch, -100, -200, -300, 212, 434, 656, 10, 20, 30, 0.375f, animation);
            pump(33);
        }
        require(!received.empty() && received.back().origin_x == -100 && received.back().pos_x == 212,
                "normal rebased relay did not resume after correction");
        received.clear();
        second.send_local_transform(epoch + 1, 0, 0, 0, 7, 8, 9, 0, 0, 0);
        pump(300);
        require(received.empty(), "wrong-map-generation transform leaked");
        require(!second.take_local_correction(correction), "wrong-map-generation transform caused snap-back");
        first.select_map("level1-02");
        pump(200);
        require(first.get_session_epoch() != epoch && second.get_session_map() == "level1-02",
                "host map change did not propagate");
        const auto old_id = second.get_local_player_id();
        second.shutdown();
        pump(300);
        require(left == old_id && first.get_player_count() == 1, "disconnect not propagated");
        require(first.get_player_name(old_id) == "Player " + std::to_string(old_id), "departed name not cleaned up");
        require(first.get_player_appearance(old_id).empty(), "departed appearance not cleaned up");
        require(second.initialize("127.0.0.1", port), "reconnect start failed");
        for (int i = 0; i < 50 && !second.is_connected(); ++i) pump(100);
        pump(100);
        require(second.is_connected() && second.get_local_player_id() != old_id &&
                first.get_player_count() == 2, "reconnect did not create fresh identity");
        require(first.get_player_appearance(second.get_local_player_id()) == "guest-car", "same appearance was not resent after reconnect");
        require(second.is_deleter_enabled() && second.is_timer_enabled() && second.is_car_bumps_enabled(),
                "late-join or reconnect rules snapshot missing car bumps");
        first.select_map("");
        pump(200);
        require(second.get_session_map().empty(), "host return to lobby did not propagate");
        first.shutdown();
        pump(200);
        require(second.is_host() && second.get_player_count() == 1, "host ownership did not transfer");
        second.shutdown();
        first.shutdown();
        require(!first.initialize("bad address", port) && first.get_state() == NetworkManager::State::Failed,
                "invalid endpoint did not fail cleanly");
        first.shutdown();
        std::puts("PASS: endpoint/name validation, two-client handshake, names/rename/roster, progress wire layout, single host-owned map, map generations, three host-only rules, lobby, host transfer, disconnect and reconnect.");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "FAIL: %s\n", error.what());
        return 1;
    }
}
