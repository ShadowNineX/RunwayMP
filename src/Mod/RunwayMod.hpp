#pragma once
#include <Mod/CppUserModBase.hpp>
#include "Network/NetworkManager.hpp"
#include "UI/MenuManager.hpp"
#include "Game/EntityManager.hpp"

class RunwayMod : public RC::CppUserModBase
{
public:
    RunwayMod();
    ~RunwayMod() override;

    auto on_update() -> void override;
    auto on_unreal_init() -> void override;
    auto on_ui_init() -> void override;
    auto on_program_start() -> void override;
    auto on_cpp_mods_loaded() -> void override;

private:
    void game_tick();
    bool m_integration_failed{false};
    RC::Unreal::Hook::GlobalCallbackId m_tick_hook_id{RC::Unreal::Hook::ERROR_ID};
    NetworkManager m_net_mgr;
    MenuManager m_menu_mgr;
    EntityManager m_entity_mgr;
};
