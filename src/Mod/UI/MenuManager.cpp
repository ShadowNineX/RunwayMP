#include "MenuManager.hpp"
#include "../../Network/Endpoint.hpp"
#include "../../Network/PlayerName.hpp"
#include <Helpers/String.hpp>
#include <Unreal/CoreUObject/UObject/FStrProperty.hpp>
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <imgui.h>
#include <utility>
#include <algorithm>
#include <filesystem>
#include <string_view>

namespace {
void ModuleAnchor() {}

bool IsNameWhitespace(uint32_t codepoint) {
    return codepoint == ' ' || codepoint == 0x85 || codepoint == 0xa0 ||
           codepoint == 0x1680 || (codepoint >= 0x2000 && codepoint <= 0x200a) ||
           codepoint == 0x2028 || codepoint == 0x2029 || codepoint == 0x202f ||
           codepoint == 0x205f || codepoint == 0x3000;
}

bool NextUtf8(std::string_view text, size_t& offset, uint32_t& codepoint) {
    if (offset == text.size()) return false;
    const auto first = static_cast<uint8_t>(text[offset++]);
    unsigned extra = 0;
    uint32_t minimum = 0;
    codepoint = first;
    if (first >= 0xc2 && first <= 0xdf) { codepoint = first & 0x1f; extra = 1; minimum = 0x80; }
    else if (first >= 0xe0 && first <= 0xef) { codepoint = first & 0x0f; extra = 2; minimum = 0x800; }
    else if (first >= 0xf0 && first <= 0xf4) { codepoint = first & 7; extra = 3; minimum = 0x10000; }
    else if (first >= 0x80) return false;
    for (unsigned i = 0; i < extra; ++i) {
        if (offset == text.size()) return false;
        const auto next = static_cast<uint8_t>(text[offset++]);
        if ((next & 0xc0) != 0x80) return false;
        codepoint = (codepoint << 6) | (next & 0x3f);
    }
    return codepoint >= minimum && codepoint <= 0x10ffff &&
           !(codepoint >= 0xd800 && codepoint <= 0xdfff);
}

// Steam provides UTF-8. Trim it and shorten only at a complete UTF-8 codepoint,
// because the protocol deliberately accepts at most 32 bytes.
std::string NormalizeDisplayName(std::string_view source) {
    size_t first_visible = source.size();
    size_t last_visible_end = 0;
    for (size_t offset = 0; offset < source.size();) {
        const size_t begin = offset;
        uint32_t codepoint{};
        if (!NextUtf8(source, offset, codepoint)) return {};
        if (!IsNameWhitespace(codepoint)) {
            first_visible = std::min(first_visible, begin);
            last_visible_end = offset;
        }
    }
    if (first_visible == source.size()) return {};

    const auto trimmed = source.substr(first_visible, last_visible_end - first_visible);
    size_t safe_length = 0;
    for (size_t offset = 0; offset < trimmed.size();) {
        const size_t begin = offset;
        uint32_t ignored{};
        if (!NextUtf8(trimmed, offset, ignored) || offset > 32) break;
        safe_length = offset;
        (void)begin;
    }
    const std::string normalized{trimmed.substr(0, safe_length)};
    return RunwayMP::valid_player_name(normalized) ? normalized : std::string{};
}

bool IsObjectValid(RC::Unreal::UObject* object) {
    if (!object) return false;
    constexpr auto invalid = static_cast<RC::Unreal::EObjectFlags>(
        static_cast<uint32_t>(RC::Unreal::RF_BeginDestroyed) |
        static_cast<uint32_t>(RC::Unreal::RF_FinishDestroyed));
    return !object->HasAnyFlags(invalid);
}

enum class NeodashNameSource { PlayerId, OnlineSteam, CachedSteam };

bool IsSteamId(std::string_view value) {
    return value.size() == 17 && value.starts_with("7656119") &&
           std::all_of(value.begin(), value.end(), [](unsigned char character) {
               return character >= '0' && character <= '9';
           });
}

// initializePlayerId first stores the online persona path, but its native
// cached-identity branch also restores saveGameObject.displayName/playerid
// with saveGameObject.steamId/uniqueID. Read either completed game-owned path;
// never call initializePlayerId because it has login side effects.
std::string NeodashSteamDisplayName(NeodashNameSource& source) {
    source = NeodashNameSource::PlayerId;
    auto controller = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PC_MainMenu_C"));
    if (!IsObjectValid(controller) || controller->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject)) return {};
    auto online_property = static_cast<RC::Unreal::FBoolProperty*>(
        controller->GetPropertyByNameInChain(STR("connectedToAnOnlineService")));
    auto name_property = static_cast<RC::Unreal::FStrProperty*>(
        controller->GetPropertyByNameInChain(STR("playerid")));
    auto id_property = static_cast<RC::Unreal::FStrProperty*>(
        controller->GetPropertyByNameInChain(STR("uniqueID")));
    if (!online_property || !name_property || !id_property) return {};
    const auto online_value = online_property->ContainerPtrToValuePtr<void>(controller);
    const auto name_value = name_property->ContainerPtrToValuePtr<void>(controller);
    const auto id_value = id_property->ContainerPtrToValuePtr<void>(controller);
    if (!online_value || !name_value || !id_value) return {};
    const auto& name = name_property->GetPropertyValue(name_value);
    const auto display_name = NormalizeDisplayName(RC::to_utf8_string(
        std::basic_string_view<TCHAR>{*name, static_cast<size_t>(name.Len())}));
    if (display_name.empty() || display_name.starts_with("guest_")) return {};
    if (online_property->GetPropertyValue(online_value)) {
        source = NeodashNameSource::OnlineSteam;
        return display_name;
    }
    const auto& id = id_property->GetPropertyValue(id_value);
    const auto unique_id = RC::to_utf8_string(
        std::basic_string_view<TCHAR>{*id, static_cast<size_t>(id.Len())});
    if (!IsSteamId(unique_id)) return {};
    source = NeodashNameSource::CachedSteam;
    return display_name;
}
} // namespace
MenuManager::~MenuManager() { stop_server(); }

std::wstring MenuManager::mod_directory() const {
    HMODULE module{};
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                              GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                          reinterpret_cast<LPCWSTR>(&ModuleAnchor), &module)) return {};
    wchar_t path[32768]{};
    const auto length = GetModuleFileNameW(module, path, 32768);
    if (!length || length >= 32768) return {};
    return std::filesystem::path(path).parent_path().parent_path().wstring();
}

bool MenuManager::start_server(int port) {
    if (m_server_process) return false;
    const auto directory = std::filesystem::path(mod_directory()) / L"server";
    const auto executable = directory / L"runwaymp.exe";
    if (!std::filesystem::is_regular_file(executable)) {
        m_host_error = "Local server is missing. Install the complete RunwayMP package, including the server folder.";
        return false;
    }
    m_server_job = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (!m_server_job || !SetInformationJobObject(m_server_job,
            JobObjectExtendedLimitInformation, &limits, sizeof(limits))) {
        stop_server();
        m_host_error = "Windows could not prepare the local server process.";
        return false;
    }
    // No shell or user-provided command text. HTTP stays on loopback.
    std::wstring command = L"\"" + executable.wstring() + L"\" --config=server.cfg --enet-port=" +
        std::to_wstring(port) + L" --http-address=127.0.0.1:3000 --name=RunwayMP";
    STARTUPINFOW startup{sizeof(startup)};
    PROCESS_INFORMATION process{};
    if (!CreateProcessW(executable.c_str(), command.data(), nullptr, nullptr, FALSE,
                        CREATE_NO_WINDOW | CREATE_SUSPENDED, nullptr,
                        directory.c_str(), &startup, &process)) {
        const auto code = GetLastError();
        stop_server();
        m_host_error = "Could not start the local server (Windows error " + std::to_string(code) + ").";
        return false;
    }
    m_server_process = process.hProcess;
    if (!AssignProcessToJobObject(m_server_job, m_server_process) ||
        ResumeThread(process.hThread) == static_cast<DWORD>(-1)) {
        TerminateProcess(m_server_process, 1);
        CloseHandle(process.hThread);
        stop_server();
        m_host_error = "Windows could not start the managed server. Run the server separately and use Join.";
        return false;
    }
    CloseHandle(process.hThread);
    m_host_port = port;
    m_host_error.clear();
    return true;
}

void MenuManager::stop_server() {
    // This job contains only the server started by this mod, never other hosts.
    if (m_server_job) { CloseHandle(m_server_job); m_server_job = nullptr; }
    if (m_server_process) { CloseHandle(m_server_process); m_server_process = nullptr; }
}

void MenuManager::enqueue(Command command, uint8_t rules) {
    std::lock_guard lock(m_mutex);
    if (m_request.command == Command::None) m_request = {command, m_address, m_port, rules};
}

void MenuManager::refresh_display_name(NetworkManager& network, bool force) {
    const auto now = std::chrono::steady_clock::now();
    if (!force && m_last_name_lookup != std::chrono::steady_clock::time_point{} &&
        now - m_last_name_lookup < std::chrono::seconds(1)) return;
    m_last_name_lookup = now;

    NeodashNameSource name_source{};
    const auto detected_name = NeodashSteamDisplayName(name_source);
    m_display_name_source = name_source == NeodashNameSource::OnlineSteam ? "Neodash / Steam" :
                            name_source == NeodashNameSource::CachedSteam ? "Neodash / Steam (cached)" :
                            "Player ID";

    const auto player_id = network.get_local_player_id();
    const bool session_changed = player_id != m_last_name_player_id;
    const bool name_changed = detected_name != m_display_name;
    m_display_name = std::move(detected_name);
    m_last_name_player_id = player_id;

    if (network.get_state() == NetworkManager::State::Connected && !m_display_name.empty() &&
        (force || name_changed || session_changed || m_display_name != m_last_sent_display_name)) {
        network.set_player_name(m_display_name);
        m_last_sent_display_name = m_display_name;
    }
}

void MenuManager::update(NetworkManager& network) {
    // Run before processing a Join/Host request so the initial welcome packet
    // receives the same display name as later automatic refreshes.
    refresh_display_name(network);
    Request request;
    {
        std::lock_guard lock(m_mutex);
        request = std::exchange(m_request, {});
    }
    if (m_server_process && WaitForSingleObject(m_server_process, 0) == WAIT_OBJECT_0) {
        stop_server();
        network.shutdown();
        m_host_error = "Local server stopped. Check whether the UDP game port or HTTP port 3000 is already in use.";
    }
    switch (request.command) {
    case Command::Join:
        if (!RunwayMP::validate_endpoint(request.address, request.port, m_host_error)) break;
        m_endpoint = request.address + ":" + std::to_string(request.port);
        network.initialize(request.address, static_cast<uint16_t>(request.port), m_display_name);
        break;
    case Command::Host:
        if (!RunwayMP::validate_endpoint("127.0.0.1", request.port, m_host_error)) break;
        if (start_server(request.port)) {
            m_endpoint = "127.0.0.1:" + std::to_string(request.port);
            network.initialize("127.0.0.1", static_cast<uint16_t>(request.port), m_display_name);
        }
        break;
    case Command::Disconnect: network.shutdown(); break;
    case Command::SetRules: network.set_rules(request.rules); break;
    case Command::RejoinHost:
        if (m_server_process) network.initialize("127.0.0.1", static_cast<uint16_t>(m_host_port), m_display_name);
        break;
    case Command::StopHost:
        network.shutdown();
        stop_server();
        m_host_error.clear();
        break;
    case Command::None: break;
    }
    // Welcome can assign a new player ID during the same tick. Send the name
    // for that identity immediately rather than waiting for the next poll.
    refresh_display_name(network, request.command == Command::Join || request.command == Command::Host ||
                                       request.command == Command::RejoinHost);
}

void MenuManager::publish(const NetworkManager& network, const std::string& level,
                         uint32_t visible, const std::string& game_status) {
    Snapshot snapshot;
    snapshot.state = network.get_state();
    snapshot.player_id = network.get_local_player_id();
    snapshot.player_name = network.get_player_name(snapshot.player_id);
    snapshot.name_source = m_display_name_source;
    snapshot.players = network.get_player_count();
    snapshot.host_id = network.get_host_id();
    snapshot.server_level = network.get_session_map();
    snapshot.deleter_enabled = network.is_deleter_enabled();
    snapshot.timer_enabled = network.is_timer_enabled();
    snapshot.car_bumps_enabled = network.is_car_bumps_enabled();
    snapshot.ping = network.get_ping_ms();
    snapshot.visible = visible;
    snapshot.hosting = m_server_process != nullptr;
    snapshot.endpoint = m_endpoint;
    snapshot.error = m_host_error.empty() ? network.get_last_error() : m_host_error;
    snapshot.level = level;
    snapshot.game_status = game_status;
    std::lock_guard lock(m_mutex);
    m_snapshot = std::move(snapshot);
}

void MenuManager::report_fault(const std::string& error) {
    stop_server();
    std::lock_guard lock(m_mutex);
    m_request = {};
    m_snapshot = {};
    m_snapshot.faulted = true;
    m_snapshot.state = NetworkManager::State::Failed;
    m_snapshot.error = error;
    m_snapshot.game_status = "Synchronization stopped after a game integration fault. Restart the game.";
}

void MenuManager::render() {
    Snapshot snapshot;
    bool pending;
    {
        std::lock_guard lock(m_mutex);
        snapshot = m_snapshot;
        pending = m_request.command != Command::None;
    }
    const bool connecting = snapshot.state == NetworkManager::State::Connecting;
    const bool connected = snapshot.state == NetworkManager::State::Connected;
    const bool active = connecting || connected;
    const bool session_host = connected && snapshot.player_id != 0 &&
                              snapshot.host_id == snapshot.player_id;
    ImGui::PushFont(nullptr, std::max(20.0f, ImGui::GetStyle().FontSizeBase));
    ImGui::PushStyleVar(ImGuiStyleVar_FramePadding, ImVec2(10, 7));
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(10, 9));
    // UE4SS's outer window disables scrolling; keep our controls reachable
    // when the debug window is smaller than the session panel.
    ImGui::BeginChild("RunwayMPContent");
    ImGui::PushTextWrapPos();
    ImGui::TextUnformatted("RunwayMP");
    ImGui::TextWrapped("One server, one shared level. The session host chooses the track. Car bumps are host-controlled and experimental.");
    ImGui::Spacing();
    ImGui::SeparatorText("Connection");
    ImGui::TextUnformatted(connected ? "Connected" : connecting ? "Joining server..." : "Offline");
    if (!snapshot.endpoint.empty()) ImGui::Text("Server: %s", snapshot.endpoint.c_str());
    if (!snapshot.error.empty()) ImGui::TextWrapped("%s", snapshot.error.c_str());
    if (snapshot.faulted) {
        ImGui::TextWrapped("%s", snapshot.game_status.c_str());
        ImGui::PopTextWrapPos();
        ImGui::EndChild();
        ImGui::PopStyleVar(2);
        ImGui::PopFont();
        return;
    }
    ImGui::BeginDisabled(active || pending || snapshot.hosting);
    ImGui::SetNextItemWidth(ImGui::GetFontSize() * 22);
    ImGui::InputText("Server IPv4", m_address, sizeof(m_address));
    ImGui::SetNextItemWidth(ImGui::GetFontSize() * 10);
    ImGui::InputInt("UDP port", &m_port, 0);
    const bool valid = RunwayMP::validate_endpoint(m_address, m_port, m_form_error);
    if (!valid) ImGui::TextWrapped("%s", m_form_error.c_str());
    ImGui::BeginDisabled(!valid);
    if (ImGui::Button("Join server")) enqueue(Command::Join);
    ImGui::EndDisabled();
    ImGui::SameLine();
    ImGui::BeginDisabled(m_port < 1 || m_port > 65535);
    if (ImGui::Button("Host locally")) enqueue(Command::Host);
    ImGui::EndDisabled();
    ImGui::EndDisabled();
    ImGui::BeginDisabled(pending);
    if (active && ImGui::Button(connecting ? "Cancel connection" : "Disconnect")) enqueue(Command::Disconnect);
    if (snapshot.hosting) {
        ImGui::TextWrapped("Your local server is running. Friends join using your PC's LAN or VPN IPv4 address and this UDP port.");
        if (!active && ImGui::Button("Rejoin my server")) enqueue(Command::RejoinHost);
        if (ImGui::Button("Stop hosting and disconnect everyone")) enqueue(Command::StopHost);
    }
    ImGui::EndDisabled();
    ImGui::Spacing();
    ImGui::SeparatorText("Session");
    if (connected) {
        ImGui::Text("Driving as: %s", snapshot.player_name.c_str());
        if (!snapshot.name_source.empty()) ImGui::Text("Name source: %s", snapshot.name_source.c_str());
        ImGui::Text("Player %u  |  %u online  |  %u ms", snapshot.player_id, snapshot.players, snapshot.ping);
        ImGui::Text("Remote cars on this level: %u", snapshot.visible);
        ImGui::Text("Session host: player %u%s", snapshot.host_id,
                    snapshot.host_id == snapshot.player_id ? " (you)" : "");
        ImGui::Text("Server level: %s", snapshot.server_level.empty() ? "Waiting for host" : snapshot.server_level.c_str());
    }
    if (!snapshot.level.empty()) ImGui::Text("Level: %s", snapshot.level.c_str());
    ImGui::TextWrapped("%s", snapshot.game_status.c_str());
    if (connected) {
        ImGui::Spacing();
        ImGui::SeparatorText("Server rules");
        if (session_host) {
            ImGui::BeginDisabled(pending);
            bool deleter = snapshot.deleter_enabled, timer = snapshot.timer_enabled;
            bool car_bumps = snapshot.car_bumps_enabled;
            const auto rules = [&]() {
                return static_cast<uint8_t>((deleter ? RunwayProtocol::DeleterEnabled : 0) |
                                            (timer ? RunwayProtocol::TimerEnabled : 0) |
                                            (car_bumps ? RunwayProtocol::CarBumpsEnabled : 0));
            };
            if (ImGui::Checkbox("Deleter enabled", &deleter))
                enqueue(Command::SetRules, rules());
            if (ImGui::Checkbox("Race timer enabled", &timer))
                enqueue(Command::SetRules, rules());
            if (ImGui::Checkbox("Car bumps (experimental)", &car_bumps))
                enqueue(Command::SetRules, rules());
            ImGui::EndDisabled();
            ImGui::TextWrapped("Disabling is immediate. Re-enabling the deleter takes effect on your next restart.");
        } else {
            ImGui::Text("Deleter: %s", snapshot.deleter_enabled ? "Enabled" : "Disabled");
            ImGui::Text("Race timer: %s", snapshot.timer_enabled ? "Enabled" : "Disabled");
            ImGui::Text("Car bumps: %s", snapshot.car_bumps_enabled ? "Enabled (experimental)" : "Disabled");
        }
    }
    ImGui::Spacing();
    ImGui::SeparatorText("Play together");
    ImGui::TextWrapped("1. The host chooses a level in Neodash.\n2. Everyone selects the Server level shown above. Other tracks cannot participate in this session.\n3. Pause and reset affect only your game. Other drivers continue.");
    ImGui::TextWrapped("Automatic level travel and synchronized race starts are not enabled yet. For internet play, use a reachable server or a shared VPN; direct hosting needs the UDP game port forwarded.");
    ImGui::PopTextWrapPos();
    ImGui::EndChild();
    ImGui::PopStyleVar(2);
    ImGui::PopFont();
}
