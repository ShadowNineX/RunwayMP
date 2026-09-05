#pragma once
#include "../../Network/NetworkManager.hpp"
#include <chrono>
#include <mutex>
#include <string>

// Only copied status and commands cross between the game and ImGui threads.
class MenuManager {
public:
    MenuManager() = default;
    ~MenuManager();
    void render();
    void update(NetworkManager& network);
    void publish(const NetworkManager& network, const std::string& level,
                 uint32_t visible, const std::string& game_status);
    void report_fault(const std::string& error);
private:
    enum class Command { None, Join, Disconnect, Host, RejoinHost, StopHost, SetRules };
    struct Request {
        Command command{Command::None};
        std::string address;
        int port{7777};
        uint8_t rules{RunwayProtocol::DefaultRules};
    };
    struct Snapshot {
        NetworkManager::State state{NetworkManager::State::Disconnected};
        uint32_t player_id{}, players{}, visible{}, ping{}, host_id{};
        bool hosting{false};
        bool faulted{false};
        bool deleter_enabled{true}, timer_enabled{true}, car_bumps_enabled{false};
        std::string endpoint, error, level, server_level, game_status{"Waiting for the game tick."}, name_source;
        std::string player_name;
    };
    void enqueue(Command command, uint8_t rules = RunwayProtocol::DefaultRules);
    void refresh_display_name(NetworkManager& network, bool force = false);
    bool start_server(int port);
    void stop_server();
    std::wstring mod_directory() const;
    std::mutex m_mutex;
    Request m_request;
    Snapshot m_snapshot;
    char m_address[64]{"127.0.0.1"};
    int m_port{7777};
    int m_host_port{7777};
    std::string m_form_error, m_host_error, m_endpoint;
    // Only touched from update(), which runs on Unreal's game thread.
    std::string m_display_name;
    std::string m_display_name_source{"Player ID"};
    std::string m_last_sent_display_name;
    uint32_t m_last_name_player_id{};
    std::chrono::steady_clock::time_point m_last_name_lookup{};
    HANDLE m_server_process{nullptr};
    HANDLE m_server_job{nullptr};
};
