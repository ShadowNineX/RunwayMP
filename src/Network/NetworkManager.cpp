#include "NetworkManager.hpp"
#include "Endpoint.hpp"
#include "PlayerName.hpp"
#include "TransformValidation.hpp"
#include "VehicleValidation.hpp"

#include <cstdio>
#include <cstring>
#include <cmath>
#include <algorithm>

namespace
{
constexpr uint64_t ConnectTimeoutMs = 10000;
constexpr float MaxCarBumpDeltaVelocity = 400.0f;
constexpr size_t MaxQueuedCarBumps = 32;
constexpr uint64_t MaxCarBumpAgeMs = 500;
constexpr uint64_t MaxCarBumpFutureMs = 250;
constexpr uint64_t MaxLevelClockStaleMs = 1500;

bool IsNewerSequence(uint32_t sequence, uint32_t previous) {
    return static_cast<int32_t>(sequence - previous) > 0;
}

bool ValidCarBump(const RunwayProtocol::CarBumpPacket& packet) {
    float squared_length = 0.0f;
    for (const float component : packet.delta_velocity) {
        if (!std::isfinite(component)) return false;
        squared_length += component * component;
    }
    return std::isfinite(squared_length) && squared_length <= MaxCarBumpDeltaVelocity * MaxCarBumpDeltaVelocity;
}

bool LevelClockReady(uint32_t level_clock_epoch, uint64_t received_ms, uint32_t session_epoch) {
    return level_clock_epoch == session_epoch && received_ms != 0 && GetTickCount64() - received_ms <= MaxLevelClockStaleMs;
}

bool ValidMapId(const std::string& id) {
    if (id.size() > 64) return false;
    for (const unsigned char character : id) {
        if (!((character >= 'a' && character <= 'z') || (character >= 'A' && character <= 'Z') ||
              (character >= '0' && character <= '9') || character == '_' || character == '.' ||
              character == '/' || character == '-')) return false;
    }
    return true;
}
}

NetworkManager::~NetworkManager()
{
    shutdown();
}

void NetworkManager::fail_connection(const char *message)
{
    if (m_peer)
    {
        enet_peer_reset(m_peer);
        m_peer = nullptr;
    }
    if (m_client) {
        enet_host_destroy(m_client);
        m_client = nullptr;
    }
    if (m_enet_initialized) {
        enet_deinitialize();
        m_enet_initialized = false;
    }
    m_local_player_id = 0;
    m_player_count = 0;
    m_state = State::Failed;
    m_has_session = false;
    m_rules = RunwayProtocol::DefaultRules;
    m_host_id = m_session_epoch = 0;
    m_session_map.clear();
    m_roster.clear();
    m_player_names.clear();
    m_player_appearances.clear();
    m_appearance_sent = false;
    m_has_local_correction = false;
    m_last_car_bump_event_sequence = 0;
    m_has_car_bump_sequence = false;
    m_car_bumps.clear();
    m_level_clock_epoch = m_level_clock_sequence = 0;
    m_has_level_clock_sequence = false;
    m_level_clock_elapsed_ms = m_level_clock_received_ms = 0;
    m_last_error = message ? message : "Connection failed";
    m_managed_match=false; m_admission_token.clear(); m_ready_intent=false; m_native_ready_sent=false; m_has_spawn_grant=false; m_approved_map={}; m_match_phase=m_match_mode=0; m_round_id=m_spawn_generation=0; m_race_start_ms=0; m_clock_received_ms=0; m_clock_uncertainty_ms=UINT32_MAX;
    printf("[RunwayMP] %s\n", m_last_error.c_str());
}

bool NetworkManager::send_reliable(const void* data, size_t size, const char* failure_message)
{
    ENetPacket* outgoing = enet_packet_create(data, size, ENET_PACKET_FLAG_RELIABLE);
    if (!outgoing) {
        fail_connection(failure_message);
        return false;
    }
    if (enet_peer_send(m_peer, 1, outgoing) != 0) {
        enet_packet_destroy(outgoing);
        fail_connection(failure_message);
        return false;
    }
    return true;
}

bool NetworkManager::initialize(const std::string &ip, uint16_t port, const std::string& display_name, const std::string& admission_token)
{
    shutdown();
    m_server_ip = ip;
    m_server_port = port;
    m_last_error.clear();
    m_next_sequence = 0;
    m_appearance_sent = false;
    m_has_local_correction = false;
    m_last_car_bump_event_sequence = 0;
    m_has_car_bump_sequence = false;
    m_car_bumps.clear();
    m_level_clock_epoch = m_level_clock_sequence = 0;
    m_has_level_clock_sequence = false;
    m_level_clock_elapsed_ms = m_level_clock_received_ms = 0;
    m_display_name = display_name;
    m_admission_token = admission_token;
    m_managed_match = !m_admission_token.empty();
    m_ready_intent = false;
    m_match_phase = 0; m_round_id = m_spawn_generation = 0; m_match_deadline_ms = 0; m_has_spawn_grant = false;
    m_race_start_ms=0; m_clock_received_ms=0; m_clock_uncertainty_ms=UINT32_MAX; m_next_clock_ping_ms=0; m_last_clock_ping_ms=0;
    if (!RunwayMP::valid_player_name(display_name, true)) {
        fail_connection("Player name must be valid UTF-8, at most 32 bytes, without control characters.");
        return false;
    }

    std::string validation_error;
    if (!RunwayMP::validate_endpoint(m_server_ip, m_server_port, validation_error))
    {
        fail_connection(validation_error.c_str());
        return false;
    }

    if (enet_initialize() != 0)
    {
        fail_connection("ENet initialization failed");
        return false;
    }
    m_enet_initialized = true;

    m_client = enet_host_create(nullptr, 1, 2, 0, 0);
    if (!m_client)
    {
        fail_connection("Failed to create ENet client host");
        return false;
    }

    ENetAddress address{};
    if (enet_address_set_host_ip(&address, m_server_ip == "localhost" ? "127.0.0.1" : m_server_ip.c_str()) != 0)
    {
        enet_host_destroy(m_client);
        m_client = nullptr;
        enet_deinitialize();
        m_enet_initialized = false;
        fail_connection("Could not resolve server address");
        return false;
    }
    address.port = m_server_port;

    m_peer = enet_host_connect(m_client, &address, 2, RunwayProtocol::Version);
    if (!m_peer)
    {
        enet_host_destroy(m_client);
        m_client = nullptr;
        enet_deinitialize();
        m_enet_initialized = false;
        fail_connection("No available peer for server connection");
        return false;
    }

    m_connect_started_ms = GetTickCount64();
    m_state = State::Connecting;
    printf("[RunwayMP] Connecting to %s:%u...\n", m_server_ip.c_str(), m_server_port);
    return true;
}

void NetworkManager::shutdown()
{
    if (m_peer)
    {
        enet_peer_disconnect_now(m_peer, 0);
        m_peer = nullptr;
    }
    if (m_client)
    {
        enet_host_destroy(m_client);
        m_client = nullptr;
    }
    if (m_enet_initialized)
    {
        enet_deinitialize();
        m_enet_initialized = false;
    }

    m_local_player_id = 0;
    m_player_count = 0;
    m_next_sequence = 0;
    m_connect_started_ms = 0;
    m_has_session = false;
    m_rules = RunwayProtocol::DefaultRules;
    m_host_id = m_session_epoch = 0;
    m_session_map.clear();
    m_roster.clear();
    m_player_names.clear();
    m_player_appearances.clear();
    m_appearance_sent = false;
    m_has_local_correction = false;
    m_state = State::Disconnected;
    m_managed_match=false; m_admission_token.clear(); m_ready_intent=false; m_native_ready_sent=false; m_has_spawn_grant=false; m_approved_map={}; m_match_phase=m_match_mode=0; m_round_id=m_spawn_generation=0; m_race_start_ms=0; m_clock_received_ms=0; m_clock_uncertainty_ms=UINT32_MAX;
    m_last_error.clear();
}

void NetworkManager::update(
    const std::function<void(const PlayerPacket &packet)> &on_remote_packet,
    const std::function<void(uint32_t player_id)> &on_player_left)
{
    if (!m_client || (m_state != State::Connecting && m_state != State::Connected))
        return;

    ENetEvent event{};
    // Bound work per frame even when a server floods packets.
    int serviced = 0;
    int service_result = 0;
    while (m_client && serviced++ < 256 && (service_result = enet_host_service(m_client, &event, 0)) > 0)
    {
        switch (event.type)
        {
        case ENET_EVENT_TYPE_CONNECT:
            printf("[RunwayMP] ENet transport connected; awaiting server identity.\n");
            if (m_managed_match) {
                if (m_admission_token.size() > sizeof(RunwayProtocol::AuthenticatePacket::token)) { fail_connection("Admission token is invalid."); return; }
                RunwayProtocol::AuthenticatePacket auth{}; auth.token_len = static_cast<uint16_t>(m_admission_token.size()); std::memcpy(auth.token, m_admission_token.data(), m_admission_token.size());
                send_reliable(&auth, sizeof(auth), "Could not authenticate with match server.");
            }
            break;

        case ENET_EVENT_TYPE_RECEIVE:
        {
            const void *data = event.packet->data;
            const size_t size = event.packet->dataLength;
            if (size >= sizeof(RunwayProtocol::PacketHeader))
            {
                RunwayProtocol::PacketHeader header{};
                std::memcpy(&header, data, sizeof(header));

                if (event.channelID == 1 && header.type == RunwayProtocol::PacketType::Welcome &&
                    RunwayProtocol::has_valid_header(
                        data, size, RunwayProtocol::PacketType::Welcome,
                        sizeof(RunwayProtocol::WelcomePacket)))
                {
                    RunwayProtocol::WelcomePacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    if (m_state == State::Connecting && packet.player_id != 0 && packet.player_count != 0)
                    {
                        m_local_player_id = packet.player_id;
                        m_player_count = packet.player_count;
                        m_state = State::Connected;
                        m_last_error.clear();
                        if (!m_display_name.empty()) set_player_name(m_display_name);
                        if (m_client && !m_display_appearance.empty()) set_appearance(m_display_appearance);
                        if (m_state == State::Connected)
                            printf("[RunwayMP] Connected as player %u (%u online).\n",
                                   m_local_player_id, m_player_count);
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 && (header.type == RunwayProtocol::PacketType::PlayerJoined ||
                          header.type == RunwayProtocol::PacketType::PlayerLeft) &&
                         RunwayProtocol::has_valid_header(
                             data, size, header.type,
                             sizeof(RunwayProtocol::PlayerEventPacket)))
                {
                    RunwayProtocol::PlayerEventPacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    m_player_count = packet.player_count;
                    if (header.type == RunwayProtocol::PacketType::PlayerJoined)
                        m_roster.insert(packet.player_id);
                    else
                    {
                        m_roster.erase(packet.player_id);
                        m_player_names.erase(packet.player_id);
                        m_player_appearances.erase(packet.player_id);
                    }
                    if (header.type == RunwayProtocol::PacketType::PlayerLeft &&
                        packet.player_id != m_local_player_id && on_player_left)
                    {
                        on_player_left(packet.player_id);
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 &&
                         RunwayProtocol::has_valid_header(data, size, RunwayProtocol::PacketType::PlayerAppearance,
                                                          sizeof(RunwayProtocol::PlayerAppearancePacket)))
                {
                    RunwayProtocol::PlayerAppearancePacket packet{}; std::memcpy(&packet, data, sizeof(packet));
                    if (packet.appearance_len > 0 && packet.appearance_len <= sizeof(packet.appearance) && !packet.reserved &&
                        (packet.player_id == m_local_player_id || m_roster.contains(packet.player_id))) {
                        std::string appearance(packet.appearance, packet.appearance_len); bool padding = true;
                        for (size_t index = packet.appearance_len; index < sizeof(packet.appearance); ++index) if (packet.appearance[index]) padding = false;
                        if (padding && RunwayMP::valid_appearance(appearance)) m_player_appearances[packet.player_id] = std::move(appearance);
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 &&
                         RunwayProtocol::has_valid_header(data, size, RunwayProtocol::PacketType::PlayerName,
                                                         sizeof(RunwayProtocol::PlayerNamePacket)))
                {
                    RunwayProtocol::PlayerNamePacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    if (packet.name_len > 0 && packet.name_len <= sizeof(packet.name) &&
                        !packet.reserved[0] && !packet.reserved[1] && !packet.reserved[2] &&
                        (packet.player_id == m_local_player_id || m_roster.contains(packet.player_id))) {
                        const std::string name(packet.name, packet.name_len);
                        bool padding_valid = true;
                        for (size_t i = packet.name_len; i < sizeof(packet.name); ++i)
                            if (packet.name[i]) padding_valid = false;
                        if (padding_valid && RunwayMP::valid_player_name(name)) m_player_names[packet.player_id] = name;
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 &&
                         RunwayProtocol::has_valid_header(data, size, RunwayProtocol::PacketType::CarBump,
                                                          sizeof(RunwayProtocol::CarBumpPacket)))
                {
                    RunwayProtocol::CarBumpPacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    const uint64_t now_ms = GetTickCount64();
                    const bool clock_ready = LevelClockReady(m_level_clock_epoch, m_level_clock_received_ms, m_session_epoch);
                    const uint64_t estimated_level_ms = m_level_clock_elapsed_ms + (clock_ready ? now_ms - m_level_clock_received_ms + std::min<uint64_t>(get_ping_ms() / 2, 250) : 0);
                    const bool clock_valid = clock_ready &&
                        (packet.issued_ms >= estimated_level_ms
                            ? packet.issued_ms - estimated_level_ms <= MaxCarBumpFutureMs
                            : estimated_level_ms - packet.issued_ms <= MaxCarBumpAgeMs);
                    if (m_has_session && (m_rules & RunwayProtocol::CarBumpsEnabled) != 0 &&
                        packet.map_epoch == m_session_epoch && packet.event_sequence != 0 &&
                        (!m_has_car_bump_sequence || IsNewerSequence(packet.event_sequence, m_last_car_bump_event_sequence)) && clock_valid && ValidCarBump(packet)) {
                        m_last_car_bump_event_sequence = packet.event_sequence;
                        m_has_car_bump_sequence = true;
                        if (m_car_bumps.size() == MaxQueuedCarBumps) m_car_bumps.erase(m_car_bumps.begin());
                        m_car_bumps.push_back(packet);
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 &&
                         RunwayProtocol::has_valid_header(data, size, RunwayProtocol::PacketType::LevelClock,
                                                          sizeof(RunwayProtocol::LevelClockPacket)))
                {
                    RunwayProtocol::LevelClockPacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    if (m_has_session && !m_session_map.empty() && packet.map_epoch == m_session_epoch &&
                        packet.event_sequence != 0 &&
                        (m_level_clock_epoch != packet.map_epoch || !m_has_level_clock_sequence || IsNewerSequence(packet.event_sequence, m_level_clock_sequence))) {
                        m_level_clock_epoch = packet.map_epoch;
                        m_level_clock_sequence = packet.event_sequence;
                        m_has_level_clock_sequence = true;
                        m_level_clock_elapsed_ms = packet.elapsed_ms;
                        m_level_clock_received_ms = GetTickCount64();
                    }
                }
                else if (m_state == State::Connected && header.type == RunwayProtocol::PacketType::SessionState &&
                         event.channelID == 1 && RunwayProtocol::has_valid_header(data, size,
                             RunwayProtocol::PacketType::SessionState, sizeof(RunwayProtocol::SessionStatePacket)))
                {
                    RunwayProtocol::SessionStatePacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    if (packet.map_id_len <= sizeof(packet.map_id) && packet.host_id != 0 &&
                        packet.player_count != 0 && !packet.reserved[0] && !packet.reserved[1] &&
                        (packet.rules & ~RunwayProtocol::ValidRulesMask) == 0) {
                        std::string id(packet.map_id, packet.map_id_len);
                        bool padding_valid = true;
                        for (size_t i = packet.map_id_len; i < sizeof(packet.map_id); ++i)
                            if (packet.map_id[i]) padding_valid = false;
                        if (ValidMapId(id) && padding_valid && (id.empty() || packet.map_epoch != 0)) {
                            const bool rules_disabled_bumps = (m_rules & RunwayProtocol::CarBumpsEnabled) != 0 &&
                                (packet.rules & RunwayProtocol::CarBumpsEnabled) == 0;
                            const bool map_changed = packet.map_epoch != m_session_epoch;
                            m_host_id = packet.host_id;
                            m_player_count = packet.player_count;
                            m_session_epoch = packet.map_epoch;
                            m_session_map = std::move(id);
                            m_has_session = true;
                            m_rules = packet.rules;
                            if (rules_disabled_bumps || map_changed) {
                                m_last_car_bump_event_sequence = 0;
                                m_has_car_bump_sequence = false;
                                m_car_bumps.clear();
                            }
                            if (map_changed) {
                                m_ready_intent = false;
                                m_native_ready_sent = false;
                                m_has_local_correction = false;
                                m_level_clock_epoch = m_level_clock_sequence = 0;
                                m_has_level_clock_sequence = false;
                                m_level_clock_elapsed_ms = m_level_clock_received_ms = 0;
                            }
                        }
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 && header.type == RunwayProtocol::PacketType::MatchState &&
                         RunwayProtocol::has_valid_header(data, size, RunwayProtocol::PacketType::MatchState, sizeof(RunwayProtocol::MatchStatePacket))) {
                    RunwayProtocol::MatchStatePacket packet{}; std::memcpy(&packet, data, sizeof(packet));
                    if (m_managed_match && packet.phase <= 6 && packet.mode <= 1 && packet.map_id_len <= sizeof(packet.map_id) && packet.deadline_ms <= INT64_MAX && packet.race_start_ms <= INT64_MAX && packet.round_id >= m_round_id) {
                        m_match_phase=packet.phase; m_match_mode=packet.mode; m_round_id=packet.round_id; m_match_deadline_ms=packet.deadline_ms;
                        m_race_start_ms=packet.race_start_ms;
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 && header.type == RunwayProtocol::PacketType::TimePong &&
                         RunwayProtocol::has_valid_header(data,size,RunwayProtocol::PacketType::TimePong,sizeof(RunwayProtocol::TimeSyncPacket))) {
                    RunwayProtocol::TimeSyncPacket packet{}; std::memcpy(&packet,data,sizeof(packet)); const uint64_t now=GetTickCount64();
                    if (m_managed_match && packet.server_ms != 0 && packet.server_ms <= INT64_MAX && packet.client_ms == m_last_clock_ping_ms && packet.client_ms <= now && now-packet.client_ms <= 5000) {
                        const uint64_t rtt=now-packet.client_ms; m_server_clock_offset_ms=static_cast<int64_t>(packet.server_ms)-static_cast<int64_t>(packet.client_ms+rtt/2); m_clock_uncertainty_ms=static_cast<uint32_t>(std::min<uint64_t>(UINT32_MAX,rtt/2+50));m_clock_received_ms=now;
                    }
                }
                else if (m_state == State::Connected && event.channelID == 1 && header.type == RunwayProtocol::PacketType::SpawnGrant &&
                         RunwayProtocol::has_valid_header(data, size, RunwayProtocol::PacketType::SpawnGrant, sizeof(RunwayProtocol::SpawnGrantPacket))) {
                    RunwayProtocol::SpawnGrantPacket packet{}; std::memcpy(&packet,data,sizeof(packet));
                    if (m_managed_match && packet.player_id == m_local_player_id && packet.round_id == m_round_id && packet.spawn_generation > m_spawn_generation) { m_spawn_generation=packet.spawn_generation; m_spawn_grant=packet; m_has_spawn_grant=true; }
                }
                else if (m_state == State::Connected && event.channelID == 0 && header.type == RunwayProtocol::PacketType::ServerTransform &&
                         RunwayProtocol::has_valid_header(
                             data, size, RunwayProtocol::PacketType::ServerTransform,
                             sizeof(PlayerPacket)))
                {
                    PlayerPacket packet{};
                    std::memcpy(&packet, data, sizeof(packet));
                    if (m_has_session && !m_session_map.empty() && packet.map_epoch == m_session_epoch &&
                        packet.player_id != 0 && (packet.player_id == m_local_player_id || m_roster.contains(packet.player_id)) &&
                        RunwayMP::valid_transform(packet.origin_x, packet.origin_y, packet.origin_z,
                                                   packet.pos_x, packet.pos_y, packet.pos_z,
                                                   packet.pitch, packet.yaw, packet.roll) &&
                        RunwayMP::valid_vehicle_animation(packet.animation) &&
                        std::isfinite(packet.progress) &&
                        (packet.progress == -1.0f || (packet.progress >= 0.0f && packet.progress <= 1.0f)) &&
                        (packet.player_id == m_local_player_id || on_remote_packet))
                    {
                        if (packet.player_id == m_local_player_id)
                        {
                            if ((event.packet->flags & ENET_PACKET_FLAG_RELIABLE) != 0 &&
                                (!m_managed_match || (packet.round_id == m_round_id && packet.spawn_generation == m_spawn_generation)))
                            {
                                m_local_correction = packet;
                                m_has_local_correction = true;
                            }
                        }
                        else if (!m_managed_match || packet.round_id == m_round_id)
                            on_remote_packet(packet);
                    }
                }
            }
            enet_packet_destroy(event.packet);
            if (!m_client)
                return;
            break;
        }

        case ENET_EVENT_TYPE_DISCONNECT:
            m_peer = nullptr;
            m_local_player_id = 0;
            m_player_count = 0;
            m_has_session = false;
            m_rules = RunwayProtocol::DefaultRules;
            m_host_id = m_session_epoch = 0;
            m_session_map.clear();
            m_roster.clear();
            m_player_names.clear();
            m_player_appearances.clear();
            m_appearance_sent = false;
            m_has_local_correction = false;
            m_last_car_bump_event_sequence = 0;
            m_has_car_bump_sequence = false;
            m_car_bumps.clear();
            m_level_clock_epoch = m_level_clock_sequence = 0;
            m_has_level_clock_sequence = false;
            m_level_clock_elapsed_ms = m_level_clock_received_ms = 0;
            m_state = State::Failed;
            m_managed_match=false; m_admission_token.clear(); m_ready_intent=false; m_native_ready_sent=false; m_has_spawn_grant=false; m_approved_map={}; m_match_phase=m_match_mode=0; m_round_id=m_spawn_generation=0; m_race_start_ms=0; m_clock_received_ms=0; m_clock_uncertainty_ms=UINT32_MAX;
            m_last_error = "Disconnected from server";
            printf("[RunwayMP] Disconnected from ENet server.\n");
            break;

        case ENET_EVENT_TYPE_NONE:
            break;
        }
    }

    if (service_result < 0) {
        fail_connection("Network socket failed. Check your connection and rejoin.");
        return;
    }
    if (m_state == State::Connecting &&
        GetTickCount64() - m_connect_started_ms >= ConnectTimeoutMs)
    {
        fail_connection("Connection timed out. Check the server address, UDP port, and matching mod versions.");
    }
    if (m_state == State::Connected && m_managed_match && GetTickCount64() >= m_next_clock_ping_ms) {
        RunwayProtocol::TimeSyncPacket ping{}; ping.header={RunwayProtocol::Magic,RunwayProtocol::Version,RunwayProtocol::PacketType::TimePing,static_cast<uint16_t>(sizeof(ping))}; ping.client_ms=GetTickCount64();
        ENetPacket* outgoing=enet_packet_create(&ping,sizeof(ping),0); if (outgoing && enet_peer_send(m_peer,0,outgoing)!=0) enet_packet_destroy(outgoing); m_last_clock_ping_ms=ping.client_ms; m_next_clock_ping_ms=GetTickCount64()+1000;
    }
}

bool NetworkManager::take_local_correction(PlayerPacket& packet)
{
    if (!m_has_local_correction) return false;
    packet = m_local_correction;
    m_has_local_correction = false;
    return true;
}

void NetworkManager::send_local_transform(
    uint32_t map_epoch, int32_t origin_x, int32_t origin_y, int32_t origin_z,
    float x, float y, float z, float pitch, float yaw, float roll, float progress, const RunwayProtocol::VehicleAnimation& animation)
{
    if (!m_peer || !has_session() || m_session_map.empty() || map_epoch != m_session_epoch)
        return;
    if (!RunwayMP::valid_transform(origin_x, origin_y, origin_z, x, y, z, pitch, yaw, roll)) {
        printf("[RunwayMP] Dropped invalid local transform.\n");
        return;
    }

    RunwayProtocol::ClientTransformPacket packet{};
    packet.sequence = ++m_next_sequence;
    packet.map_epoch = map_epoch;
    packet.origin_x = origin_x;
    packet.origin_y = origin_y;
    packet.origin_z = origin_z;
    packet.pos_x = x;
    packet.pos_y = y;
    packet.pos_z = z;
    packet.pitch = pitch;
    packet.yaw = yaw;
    packet.roll = roll;
    packet.progress = std::isfinite(progress) && progress >= 0.0f && progress <= 1.0f ? progress : -1.0f;
    packet.animation = RunwayMP::valid_vehicle_animation(animation) ? animation : RunwayProtocol::VehicleAnimation{};
    packet.round_id = m_managed_match ? m_round_id : 0;
    packet.spawn_generation = m_managed_match ? m_spawn_generation : 0;

    ENetPacket *enet_packet = enet_packet_create(&packet, sizeof(packet), 0);
    if (enet_packet && enet_peer_send(m_peer, 0, enet_packet) != 0)
        enet_packet_destroy(enet_packet);
}

bool NetworkManager::take_spawn_grant(RunwayProtocol::SpawnGrantPacket& packet) { if (!m_has_spawn_grant) return false; packet=m_spawn_grant; m_has_spawn_grant=false; return true; }
void NetworkManager::request_ready() { if (!m_managed_match) return; RunwayProtocol::MatchActionPacket p{};p.header={RunwayProtocol::Magic,RunwayProtocol::Version,RunwayProtocol::PacketType::Ready,static_cast<uint16_t>(sizeof(p))};p.round_id=m_round_id;send_reliable(&p,sizeof(p),"Could not mark player ready."); }
void NetworkManager::request_retry() { if (!m_managed_match) return; RunwayProtocol::MatchActionPacket p{};p.header={RunwayProtocol::Magic,RunwayProtocol::Version,RunwayProtocol::PacketType::Retry,static_cast<uint16_t>(sizeof(p))};p.round_id=m_round_id;p.spawn_generation=m_spawn_generation;send_reliable(&p,sizeof(p),"Could not request retry."); }
void NetworkManager::report_finish() { if (!m_managed_match || !m_approved_map.finish_hook_supported) return; RunwayProtocol::MatchActionPacket p{};p.header={RunwayProtocol::Magic,RunwayProtocol::Version,RunwayProtocol::PacketType::Finish,static_cast<uint16_t>(sizeof(p))};p.round_id=m_round_id;p.spawn_generation=m_spawn_generation;send_reliable(&p,sizeof(p),"Could not report finish."); }
void NetworkManager::report_death() { if (!m_managed_match) return; RunwayProtocol::MatchActionPacket p{};p.header={RunwayProtocol::Magic,RunwayProtocol::Version,RunwayProtocol::PacketType::Death,static_cast<uint16_t>(sizeof(p))};p.round_id=m_round_id;p.spawn_generation=m_spawn_generation;send_reliable(&p,sizeof(p),"Could not report death."); }
bool NetworkManager::report_native_ready() {
    if (!m_managed_match || !m_ready_intent || m_native_ready_sent || !is_connected() || m_session_map.empty() ||
        m_approved_map.id != m_session_map || !m_approved_map.content_verified ||
        !m_approved_map.start_anchor_verified) return false;
    request_ready();
    m_native_ready_sent = true;
    return true;
}

std::string NetworkManager::get_player_name(uint32_t player_id) const {
    const auto it = m_player_names.find(player_id);
    return it != m_player_names.end() ? it->second : "Player " + std::to_string(player_id);
}

std::string NetworkManager::get_player_appearance(uint32_t player_id) const { const auto it = m_player_appearances.find(player_id); return it == m_player_appearances.end() ? std::string{} : it->second; }

std::vector<RunwayProtocol::CarBumpPacket> NetworkManager::take_car_bumps() {
    std::vector<RunwayProtocol::CarBumpPacket> bumps;
    bumps.swap(m_car_bumps);
    return bumps;
}

double NetworkManager::level_time_seconds() const {
    if (!LevelClockReady(m_level_clock_epoch, m_level_clock_received_ms, m_session_epoch)) return -1.0;
    const uint64_t elapsed_ms = m_level_clock_elapsed_ms + GetTickCount64() - m_level_clock_received_ms +
        std::min<uint64_t>(get_ping_ms() / 2, 250);
    return static_cast<double>(elapsed_ms) / 1000.0;
}

void NetworkManager::set_appearance(const std::string& appearance) {
    if (!RunwayMP::valid_appearance(appearance) || (appearance == m_display_appearance && m_appearance_sent)) return;
    m_display_appearance = appearance;
    if (!m_peer || !is_connected()) return;
    RunwayProtocol::SetAppearancePacket packet{}; packet.appearance_len = static_cast<uint16_t>(appearance.size()); std::memcpy(packet.appearance, appearance.data(), appearance.size());
    m_appearance_sent = send_reliable(&packet, sizeof(packet), "Could not send appearance; connection closed.");
}

void NetworkManager::set_player_name(const std::string& name) {
    if (!RunwayMP::valid_player_name(name)) return;
    m_display_name = name;
    if (!m_peer || !is_connected()) return;
    RunwayProtocol::SetNamePacket packet{};
    packet.name_len = static_cast<uint8_t>(name.size());
    std::memcpy(packet.name, name.data(), name.size());
    send_reliable(&packet, sizeof(packet), "Could not send player name; connection closed.");
}

void NetworkManager::select_map(const std::string& id)
{
    if (!m_peer || !is_host() || !ValidMapId(id)) return;
    RunwayProtocol::MapSelectPacket packet{};
    packet.map_id_len = static_cast<uint8_t>(id.size());
    std::memcpy(packet.map_id, id.data(), id.size());
    send_reliable(&packet, sizeof(packet), "Could not select map; connection closed.");
}

void NetworkManager::set_rules(uint8_t rules)
{
    if (!m_peer || !is_host() || (rules & ~RunwayProtocol::ValidRulesMask) != 0) return;
    RunwayProtocol::SetRulesPacket packet{};
    packet.rules = rules;
    send_reliable(&packet, sizeof(packet), "Could not update server rules; connection closed.");
}
