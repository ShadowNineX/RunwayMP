#pragma once

#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <enet/enet.h>

#include <cstdint>
#include <cstddef>
#include <functional>
#include <string>
#include <unordered_set>
#include <unordered_map>
#include <utility>
#include <vector>

#include "../Protocol/Packets.hpp"

class NetworkManager
{
public:
    struct ApprovedMapMetadata {
        std::string id;
        std::string revision;
        std::string content_hash;
        std::string cache_path;
        std::string native_id;
        std::string native_path;
        std::string build_identifier;
        bool custom_content{false};
        bool content_verified{false};
        bool start_anchor_verified{false};
        bool expected_start_present{false};
        float expected_start_x{}, expected_start_y{}, expected_start_z{};
        float expected_pitch{}, expected_yaw{}, expected_roll{};
        bool finish_hook_supported{false};
    };
    enum class State
    {
        Disconnected,
        Connecting,
        Connected,
        Failed,
    };

private:
    ENetHost *m_client = nullptr;
    ENetPeer *m_peer = nullptr;
    uint32_t m_local_player_id = 0;
    uint32_t m_player_count = 0;
    uint32_t m_next_sequence = 0;
    uint32_t m_host_id = 0;
    uint32_t m_session_epoch = 0;
    bool m_has_session = false;
    uint8_t m_rules = RunwayProtocol::DefaultRules;
    std::string m_session_map;
    std::unordered_set<uint32_t> m_roster;
    std::unordered_map<uint32_t, std::string> m_player_names;
    std::unordered_map<uint32_t, std::string> m_player_appearances;
    std::string m_display_name;
    std::string m_display_appearance;
    bool m_appearance_sent = false;
    PlayerPacket m_local_correction{};
    bool m_has_local_correction = false;
    uint32_t m_last_car_bump_event_sequence = 0;
    bool m_has_car_bump_sequence = false;
    std::vector<RunwayProtocol::CarBumpPacket> m_car_bumps;
    uint32_t m_level_clock_epoch = 0;
    uint32_t m_level_clock_sequence = 0;
    bool m_has_level_clock_sequence = false;
    uint64_t m_level_clock_elapsed_ms = 0;
    uint64_t m_level_clock_received_ms = 0;
    uint64_t m_connect_started_ms = 0;
    bool m_enet_initialized = false;
    State m_state = State::Disconnected;
    std::string m_last_error;
    std::string m_server_ip = "127.0.0.1";
    uint16_t m_server_port = 7777;
    std::string m_admission_token;
    bool m_managed_match = false;
    uint8_t m_match_phase = 0;
    uint8_t m_match_mode = 0;
    uint32_t m_round_id = 0;
    uint32_t m_spawn_generation = 0;
    uint64_t m_match_deadline_ms = 0;
    uint64_t m_race_start_ms = 0;
    int64_t m_server_clock_offset_ms = 0;
    uint64_t m_clock_received_ms = 0;
    uint32_t m_clock_uncertainty_ms = UINT32_MAX;
    uint64_t m_next_clock_ping_ms = 0;
    uint64_t m_last_clock_ping_ms = 0;
    RunwayProtocol::SpawnGrantPacket m_spawn_grant{};
    bool m_has_spawn_grant = false;
    ApprovedMapMetadata m_approved_map;
    bool m_native_ready_sent = false;
    bool m_ready_intent = false;

    void fail_connection(const char *message);
    bool send_reliable(const void* data, size_t size, const char* failure_message);

public:
    NetworkManager() = default;
    ~NetworkManager();

    bool initialize(const std::string &ip = "127.0.0.1", uint16_t port = 7777,
                    const std::string& display_name = {}, const std::string& admission_token = {});
    void shutdown();
    void update(const std::function<void(const PlayerPacket &packet)> &on_remote_packet,
                const std::function<void(uint32_t player_id)> &on_player_left);
    void select_map(const std::string& id);
    void set_rules(uint8_t rules);
    void set_player_name(const std::string& name);
    void set_appearance(const std::string& appearance);
    void request_ready();
    void request_retry();
    void report_finish();
    void report_death();
    void set_approved_map(ApprovedMapMetadata metadata) { m_approved_map = std::move(metadata); m_native_ready_sent = false; }
    const ApprovedMapMetadata& approved_map() const { return m_approved_map; }
    void set_ready_intent(bool ready) { m_ready_intent = ready; if (!ready) m_native_ready_sent = false; }
    void set_native_start_anchor_verified(bool verified) { m_approved_map.start_anchor_verified = verified; if (!verified) m_native_ready_sent = false; }
    void set_native_finish_hook_supported(bool supported) { m_approved_map.finish_hook_supported = supported; }
    bool report_native_ready(); // Requires user intent plus verified native content.
    bool take_spawn_grant(RunwayProtocol::SpawnGrantPacket& packet);
    bool take_local_correction(PlayerPacket& packet);
    std::string get_player_appearance(uint32_t player_id) const;
    std::string get_player_name(uint32_t player_id) const;
    std::vector<RunwayProtocol::CarBumpPacket> take_car_bumps();
    double level_time_seconds() const;
    void send_local_transform(uint32_t map_epoch, int32_t origin_x, int32_t origin_y,
                              int32_t origin_z, float x, float y, float z,
                              float pitch, float yaw, float roll, float progress = -1.0f,
                              const RunwayProtocol::VehicleAnimation& animation = {});

    uint32_t get_local_player_id() const { return m_local_player_id; }
    uint32_t get_player_count() const { return m_player_count; }
    uint32_t get_ping_ms() const { return m_peer && is_connected() ? m_peer->roundTripTime : 0; }
    uint32_t get_host_id() const { return m_host_id; }
    uint32_t get_session_epoch() const { return m_session_epoch; }
    const std::string& get_session_map() const { return m_session_map; }
    bool has_session() const { return is_connected() && m_has_session; }
    bool is_host() const { return has_session() && m_host_id == m_local_player_id; }
    bool is_deleter_enabled() const { return (m_rules & 1) != 0; }
    bool is_timer_enabled() const { return (m_rules & 2) != 0; }
    bool is_car_bumps_enabled() const { return (m_rules & RunwayProtocol::CarBumpsEnabled) != 0; }
    State get_state() const { return m_state; }
    const std::string &get_last_error() const { return m_last_error; }
    bool is_connected() const { return m_state == State::Connected; }
    bool is_active() const { return m_state == State::Connecting || m_state == State::Connected; }
    bool is_managed_match() const { return m_managed_match; }
    uint8_t match_phase() const { return m_match_phase; }
    bool is_one_life_match() const { return m_match_mode == 1; }
    uint32_t round_id() const { return m_round_id; }
    uint32_t spawn_generation() const { return m_spawn_generation; }
    bool clock_ready() const { return m_clock_received_ms != 0 && GetTickCount64()-m_clock_received_ms <= 1500 && m_clock_uncertainty_ms <= 500; }
    uint32_t clock_uncertainty_ms() const { return m_clock_uncertainty_ms; }
    bool start_allowed() const { return m_managed_match && m_match_phase == 5 && m_spawn_generation != 0 && clock_ready(); }
    double phase_remaining_seconds() const { if (!clock_ready() || !m_match_deadline_ms) return 0.0; const int64_t now=static_cast<int64_t>(GetTickCount64())+m_server_clock_offset_ms; const int64_t remaining=static_cast<int64_t>(m_match_deadline_ms)-now; return remaining>0 ? static_cast<double>(remaining)/1000.0 : 0.0; }
    double race_time_seconds() const { return start_allowed() && m_race_start_ms ? static_cast<double>(static_cast<int64_t>(GetTickCount64()) + m_server_clock_offset_ms - static_cast<int64_t>(m_race_start_ms))/1000.0 : -1.0; }
};
