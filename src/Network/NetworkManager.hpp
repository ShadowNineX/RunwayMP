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
#include <vector>

#include "../Protocol/Packets.hpp"

class NetworkManager
{
public:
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

    void fail_connection(const char *message);
    bool send_reliable(const void* data, size_t size, const char* failure_message);

public:
    NetworkManager() = default;
    ~NetworkManager();

    bool initialize(const std::string &ip = "127.0.0.1", uint16_t port = 7777,
                    const std::string& display_name = {});
    void shutdown();
    void update(const std::function<void(const PlayerPacket &packet)> &on_remote_packet,
                const std::function<void(uint32_t player_id)> &on_player_left);
    void select_map(const std::string& id);
    void set_rules(uint8_t rules);
    void set_player_name(const std::string& name);
    void set_appearance(const std::string& appearance);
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
};
