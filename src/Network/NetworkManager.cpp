#include "NetworkManager.hpp"
#include <cstdio>

NetworkManager::NetworkManager()
{
    m_local_player_id = static_cast<uint32_t>(GetCurrentProcessId()) ^ static_cast<uint32_t>(GetTickCount64() & 0xFFFFFFFF);
}

NetworkManager::~NetworkManager()
{
    shutdown();
}

bool NetworkManager::initialize(const std::string &ip, uint16_t port)
{
    m_server_ip = ip;
    m_server_port = port;

    if (enet_initialize() != 0)
    {
        printf("[RunwayMP] ENet initialization failed\n");
        return false;
    }

    m_client = enet_host_create(NULL, 1, 2, 0, 0);
    if (!m_client)
    {
        printf("[RunwayMP] Failed to create ENet client host\n");
        return false;
    }

    ENetAddress address;
    enet_address_set_host(&address, m_server_ip.c_str());
    address.port = m_server_port;

    m_peer = enet_host_connect(m_client, &address, 2, 0);
    if (!m_peer)
    {
        printf("[RunwayMP] No available peers for initiating ENet connection\n");
        return false;
    }

    m_initialized = true;
    printf("[RunwayMP] ENet client connecting to %s:%u...\n", m_server_ip.c_str(), m_server_port);
    return true;
}

void NetworkManager::shutdown()
{
    if (m_peer)
    {
        enet_peer_disconnect(m_peer, 0);
        m_peer = nullptr;
    }
    if (m_client)
    {
        enet_host_destroy(m_client);
        m_client = nullptr;
    }
    enet_deinitialize();
    m_initialized = false;
}

void NetworkManager::update(const std::function<void(const PlayerPacket &packet)> &on_remote_packet)
{
    if (!m_initialized || !m_client)
        return;

    ENetEvent event;
    while (enet_host_service(m_client, &event, 0) > 0)
    {
        switch (event.type)
        {
        case ENET_EVENT_TYPE_CONNECT:
            printf("[RunwayMP] Connected to RunwayMP ENet server!\n");
            break;
        case ENET_EVENT_TYPE_RECEIVE:
            if (event.packet->dataLength >= sizeof(PlayerPacket))
            {
                size_t count = event.packet->dataLength / sizeof(PlayerPacket);
                auto *packets = reinterpret_cast<PlayerPacket *>(event.packet->data);

                for (size_t i = 0; i < count; ++i)
                {
                    if (packets[i].player_id != m_local_player_id && on_remote_packet)
                    {
                        on_remote_packet(packets[i]);
                    }
                }
            }
            enet_packet_destroy(event.packet);
            break;
        case ENET_EVENT_TYPE_DISCONNECT:
            printf("[RunwayMP] Disconnected from ENet server.\n");
            break;
        case ENET_EVENT_TYPE_NONE:
            break;
        }
    }
}

void NetworkManager::send_local_transform(float x, float y, float z, float pitch, float yaw, float roll)
{
    if (!m_peer || !m_initialized)
        return;

    PlayerPacket send_packet{};
    send_packet.player_id = m_local_player_id;
    send_packet.pos_x = x;
    send_packet.pos_y = y;
    send_packet.pos_z = z;
    send_packet.pitch = pitch;
    send_packet.yaw = yaw;
    send_packet.roll = roll;

    ENetPacket *packet = enet_packet_create(&send_packet, sizeof(send_packet), ENET_PACKET_FLAG_UNSEQUENCED);
    enet_peer_send(m_peer, 0, packet);
}
