#pragma once

#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/UObject.hpp>
#include <Unreal/UClass.hpp>
#include <Unreal/AActor.hpp>
#include <map>
#include "../../Network/NetworkManager.hpp"

class EntityManager {
public:
    EntityManager() = default;
    ~EntityManager() = default;

    auto update(NetworkManager& net_mgr) -> void;

private:
    RC::Unreal::UClass* m_ghost_car_class{nullptr};
    RC::Unreal::UObject* m_current_world{nullptr};
    std::map<uint32_t, RC::Unreal::AActor*> m_remote_players;
    std::map<uint32_t, PlayerPacket> m_remote_packets;
    uint32_t m_update_counter{0};
};
