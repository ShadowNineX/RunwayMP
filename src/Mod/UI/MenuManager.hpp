#pragma once

#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/UObject.hpp>
#include <Unreal/CoreUObject/UObject/Class.hpp>
#include <string>
#include "../../Network/NetworkManager.hpp"

class MenuManager {
public:
    MenuManager() = default;
    ~MenuManager() = default;

    auto update(NetworkManager& net_mgr) -> void;

private:
    auto inject_runway_button(RC::Unreal::UObject* main_menu_obj) -> void;
    auto open_mp_menu(RC::Unreal::UObject* main_menu_obj, NetworkManager& net_mgr) -> void;
    auto close_mp_menu(RC::Unreal::UObject* main_menu_obj) -> void;
    auto SetButtonLabel(RC::Unreal::UObject* button_obj, const wchar_t* label) -> void;

    // UMG Menu Injection State
    RC::Unreal::UObject* m_injected_main_menu{nullptr};
    RC::Unreal::UObject* m_injected_menu{nullptr};
    RC::Unreal::UObject* m_runway_button{nullptr};
    RC::Unreal::UObject* m_mp_menu_widget{nullptr};
    RC::Unreal::UObject* m_ip_input_widget{nullptr};
    RC::Unreal::UObject* m_port_input_widget{nullptr};
    RC::Unreal::UObject* m_connect_button_widget{nullptr};
    RC::Unreal::UObject* m_connect_text_widget{nullptr};
    RC::Unreal::UObject* m_back_button_widget{nullptr};
    RC::Unreal::UObject* m_back_text_widget{nullptr};
    RC::Unreal::UObject* m_status_text_widget{nullptr};
    RC::Unreal::UObject* m_server_status_text_widget{nullptr};

    uint32_t m_update_counter{0};
    bool m_in_mp_menu{false};
    std::string m_server_ip{"127.0.0.1"};
    int m_server_port{7777};
};
