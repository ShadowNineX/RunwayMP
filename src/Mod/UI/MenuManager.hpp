#pragma once
#include "../../Network/NetworkManager.hpp"
#include "../../Network/PlatformClient.hpp"
#include "../../Network/SteamIdentity.hpp"
#include "../../Network/ContentCache.hpp"
#include "NativeMenu.hpp"
#include <chrono>
#include <map>
#include <string>

// UI and ENet run on EngineTickPost. Only copied HTTP data crosses threads.
class MenuManager {
public:
    MenuManager();
    ~MenuManager();
    void update(NetworkManager& network);
    void publish(const NetworkManager& network, const std::string& level,
                 uint32_t visible, const std::string& game_status);
    void report_fault(const std::string& error);
    bool multiplayer_active() const { return m_view.open; }
    void toggle_race_menu() { if (m_view.open) m_view.race_menu_open = !m_view.race_menu_open; }
private:
    struct CatalogMap { std::string id, revision, name, json; };
    void enter(NetworkManager& network);
    void leave(NetworkManager& network);
    void finish_leave();
    void action(NetworkManager& network, const NativeMenu::Action& action);
    void response(NetworkManager& network, const PlatformClient::Response& response);
    void refresh();
    void prepare_content(NetworkManager& network, const std::string& manifest);
    bool send(const std::string& tag, const std::string& method, const std::string& path, const std::string& body = {});
    void refresh_display_name(NetworkManager& network, bool force = false);
    std::wstring mod_directory() const;
    NativeMenu m_native;
    NativeMenu::View m_view;
    PlatformClient m_platform;
    RunwayMP::SteamIdentity m_identity;
    ContentCache m_content;
    uint64_t m_content_generation{};
    std::string m_prepared_manifest;
    bool m_content_failed{};
    NetworkManager::ApprovedMapMetadata m_approved_metadata;
    std::map<std::string, CatalogMap> m_catalog;
    std::string m_player_id, m_room_id, m_worker_id, m_room_name;
    std::string m_selected_map, m_game_status;
    bool m_authenticated{}, m_auth_sent{}, m_leaving{}, m_faulted{}, m_queued{}, m_mutating{};
    std::chrono::steady_clock::time_point m_next_poll{}, m_leave_deadline{}, m_auth_deadline{};
    // Only touched from update(), which runs on Unreal's game thread.
    std::string m_display_name;
    std::string m_display_name_source{"Player ID"};
    std::string m_last_sent_display_name;
    uint32_t m_last_name_player_id{};
    std::chrono::steady_clock::time_point m_last_name_lookup{};
};
