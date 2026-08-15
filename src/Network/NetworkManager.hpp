#pragma once

#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <enet/enet.h>

#include <cstdint>
#include <functional>
#include <string>

#include "../Protocol/Packets.hpp"

class NetworkManager
{
private:
    ENetHost *m_client = nullptr;
    ENetPeer *m_peer = nullptr;
    uint32_t m_local_player_id = 0;
    bool m_initialized = false;
    std::string m_server_ip = "127.0.0.1";
    uint16_t m_server_port = 7777;

public:
    NetworkManager();
    ~NetworkManager();

    bool initialize(const std::string &ip = "127.0.0.1", uint16_t port = 7777);
    void shutdown();
    void update(const std::function<void(const PlayerPacket &packet)> &on_remote_packet);
    void send_local_transform(float x, float y, float z, float pitch, float yaw, float roll);

    uint32_t get_local_player_id() const { return m_local_player_id; }
    bool is_connected() const { return m_peer != nullptr && m_initialized; }
};
