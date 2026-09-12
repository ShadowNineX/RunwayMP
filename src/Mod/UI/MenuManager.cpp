#include "MenuManager.hpp"
#include "../../Network/Endpoint.hpp"
#include "../../Network/PlayerName.hpp"
#include <Helpers/String.hpp>
#include <Unreal/CoreUObject/UObject/FStrProperty.hpp>
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <glaze/glaze.hpp>
#include <glaze/json/generic.hpp>
#include <fstream>
#include <cmath>
#include <iomanip>
#include <sstream>
#include <utility>
#include <algorithm>
#include <filesystem>
#include <random>
#include <string_view>
#include <windows.h>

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

namespace {
using Json = glz::generic;
const Json& field(const Json& value, const std::string& key) {
    static const Json empty;
    if (!value.is_object()) return empty;
    const auto& object = value.get_object();
    const auto it = object.find(key);
    return it == object.end() ? empty : it->second;
}
std::string text(const Json& value) { return value.is_string() ? value.get_string() : std::string{}; }
std::string text(const Json& value, const std::string& key) { return text(field(value, key)); }
uint32_t number(const Json& value, const std::string& key) {
    const auto& n = field(value, key);
    return n.is_number() && n.get_number() >= 0 && n.get_number() <= UINT32_MAX ? static_cast<uint32_t>(n.get_number()) : 0;
}
bool boolean(const Json& value, const std::string& key) {
    const auto& b = field(value, key);
    return b.is_boolean() && b.get_boolean();
}
std::string json(const Json& value) {
    const auto result = glz::write_json(value);
    return result ? *result : std::string{};
}
bool safe_id(const std::string& value) {
    return !value.empty() && value.size() <= 128 && std::all_of(value.begin(), value.end(), [](unsigned char c) {
        return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-';
    });
}
std::string seconds_text(double value) {
    std::ostringstream out;
    out << std::fixed << std::setprecision(1) << (std::max)(0.0, value);
    return out.str();
}
std::string local_dev_identity() {
    return "local-" + std::to_string(GetCurrentProcessId());
}
}

MenuManager::MenuManager() : m_content(std::filesystem::path(mod_directory())) {}
MenuManager::~MenuManager() = default;

bool MenuManager::send(const std::string& tag, const std::string& method, const std::string& path, const std::string& body) {
    if (method != "GET" && tag != "auth" && tag != "exit" && m_mutating) return false;
    if (!m_platform.request(tag, method, path, body)) {
        m_view.error = "A service request is already pending. Please wait.";
        return false;
    }
    if (method != "GET" && tag != "auth" && tag != "exit") m_mutating = true;
    return true;
}

void MenuManager::enter(NetworkManager& network) {
    if (m_view.open || m_faulted) return;
    m_view = {};
    m_view.open = true;
    m_view.status = "Connecting to multiplayer…";
    m_authenticated = m_auth_sent = m_leaving = m_mutating = false;
    m_catalog.clear();
    Json configuration;
    const auto path = std::filesystem::path(mod_directory()) / "client.json";
    std::ifstream input(path, std::ios::binary);
    std::string contents;
    if (input) {
        contents.resize(8193);
        input.read(contents.data(), static_cast<std::streamsize>(contents.size()));
        contents.resize(static_cast<size_t>(input.gcount()));
    }
    if (contents.empty() || contents.size() > 8192 || glz::read_json(configuration, contents)) {
        m_view.error = "Multiplayer is not configured. Install the operator's client package with client.json.";
        return;
    }
    if (text(configuration, "master_url").empty()) {
        m_view.error = "No multiplayer service configured. Set master_url in client.json.";
        m_view.status = "Multiplayer unavailable";
        return;
    }
    if (!m_platform.open(text(configuration, "master_url"), boolean(configuration, "allow_loopback_http"), m_view.error)) return;
    refresh_display_name(network, true);
    const bool local_dev_auth = boolean(configuration, "local_dev_auth") &&
        boolean(configuration, "allow_loopback_http");
    if (local_dev_auth) {
        if (!m_identity.begin_local_dev(local_dev_identity())) { m_view.error = m_identity.error(); return; }
    } else if (!m_identity.begin()) {
        m_view.error = m_identity.error();
        return;
    }
    m_auth_deadline = std::chrono::steady_clock::now() + std::chrono::seconds(20);
    m_view.status = local_dev_auth ? "Creating a local test session…" : "Verifying your existing Steam session…";
}

void MenuManager::leave(NetworkManager& network) {
    if (m_leaving) return;
    network.shutdown();
    m_identity.cancel();
    m_platform.cancel_pending();
    m_content.cancel(++m_content_generation);
    m_leaving = true;
    m_view.status = "Leaving multiplayer…";
    m_view.error.clear();
    m_leave_deadline = std::chrono::steady_clock::now() + std::chrono::seconds(12);
    if (!m_authenticated || !send("exit", "DELETE", "/v1/session")) finish_leave();
}

void MenuManager::finish_leave() {
    m_platform.close();
    m_identity.cancel();
    m_view = {};
    m_authenticated = m_auth_sent = m_leaving = m_queued = m_mutating = false;
    m_room_id.clear(); m_worker_id.clear(); m_player_id.clear(); m_catalog.clear();
    m_prepared_manifest.clear(); m_approved_metadata = {};
    m_native.close();
}

void MenuManager::refresh() {
    if (!m_authenticated || m_leaving) return;
    send("catalog", "GET", "/v1/catalog");
    send("directory", "GET", "/v1/directory");
    send("me", "GET", "/v1/me");
    m_next_poll = std::chrono::steady_clock::now() + std::chrono::seconds(3);
}

void MenuManager::prepare_content(NetworkManager& network, const std::string& manifest) {
    if (manifest.empty() || manifest == m_prepared_manifest) return;
    m_prepared_manifest = manifest;
    m_content_failed = false;
    m_approved_metadata = {};
    network.set_approved_map({});
    m_content.cancel(++m_content_generation);
    Json map;
    if (glz::read_json(map, manifest)) { m_content_failed = true; m_view.error = "The service returned invalid map metadata."; return; }
    NetworkManager::ApprovedMapMetadata approved;
    approved.id = text(map, "id"); approved.revision = text(map, "revision");
    approved.content_hash = text(map, "sha256");
    std::transform(approved.content_hash.begin(), approved.content_hash.end(), approved.content_hash.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    approved.build_identifier = text(map, "build_identifier");
    approved.custom_content = boolean(map, "custom_content") || !text(map, "download_url").empty();
    if (!safe_id(approved.id) || approved.revision.empty() || !ContentCache::valid_sha256(approved.content_hash)) {
        m_content_failed = true;
        m_view.error = "The selected map has no valid immutable content identity.";
        return;
    }
    const auto& start = field(map, "start");
    const auto& rotation = field(map, "rotation");
    auto vector = [](const Json& array, float& x, float& y, float& z) {
        if (!array.is_array() || array.get_array().size() != 3) return false;
        float* outputs[]{&x, &y, &z};
        for (size_t i = 0; i < 3; ++i) {
            const auto& number = array.get_array()[i];
            if (!number.is_number() || !std::isfinite(number.get_number()) || std::fabs(number.get_number()) > 2200000000.0) return false;
            *outputs[i] = static_cast<float>(number.get_number());
        }
        return true;
    };
    approved.expected_start_present = vector(start, approved.expected_start_x, approved.expected_start_y, approved.expected_start_z) &&
        vector(rotation, approved.expected_pitch, approved.expected_yaw, approved.expected_roll);
    // Download verification and native start/finish discovery are independent.
    // The manifest itself never proves that this installation loaded its map.
    m_approved_metadata = approved;
    network.set_approved_map(approved);
    wchar_t executable[32768]{};
    const auto length = GetModuleFileNameW(nullptr, executable, static_cast<DWORD>(std::size(executable)));
    if (!length || length >= std::size(executable)) { m_content_failed = true; m_view.error = "Could not locate Neodash's level directory."; return; }
    const auto levels = std::filesystem::path(executable).parent_path().parent_path().parent_path() / "Content" / "external" / "levels";
    if (approved.custom_content) {
        m_view.status = "Downloading and validating the approved map…";
        if (!m_content.download(m_content_generation, {text(map, "download_url"), approved.content_hash, number(map, "max_bytes")}, levels)) {
            m_content_failed = true;
            m_view.error = "The approved map manifest cannot be downloaded safely.";
        }
    } else {
        // Resolve only the game's own level directory, never a service-provided path.
        m_view.status = "Verifying installed campaign content…";
        m_content.verify_local(m_content_generation, levels / (approved.id + ".csv"),
            {"", approved.content_hash, number(map, "max_bytes")});
    }
}

void MenuManager::action(NetworkManager& network, const NativeMenu::Action& a) {
    using A = NativeMenu::ActionKind;
    if (a.kind == A::OpenMultiplayer) { enter(network); return; }
    if (a.kind == A::CloseMultiplayer) { leave(network); return; }
    if (!m_authenticated || m_leaving || m_faulted) return;
    Json body;
    const auto room_path = "/v1/rooms/" + m_room_id;
    switch (a.kind) {
    case A::Refresh:
        if (m_content_failed) {
            m_content_failed = false;
            m_prepared_manifest.clear();
            m_view.error.clear();
        }
        if (network.get_state() == NetworkManager::State::Failed && !m_room_id.empty()) {
            m_worker_id.clear();
            send("reconnect", "POST", room_path + "/reconnect", "{}");
        } else refresh();
        break;
    case A::QuickPlay:
        if (send("queue", "POST", "/v1/queue", R"({"mode":"retry"})")) { m_queued = true; m_view.status = "Finding a race for your party…"; }
        break;
    case A::CancelQueue: send("cancel_queue", "DELETE", "/v1/queue"); break;
    case A::CreateRoom: {
        if (m_catalog.empty()) { m_view.error = "No approved maps are available."; break; }
        const auto& map = m_catalog.begin()->second;
        body["name"] = m_display_name.empty() ? "Custom match" : m_display_name + "'s match";
        body["public"] = false;
        body["mode"] = "retry";
        Json selected; selected["id"] = map.id; selected["revision"] = map.revision;
        body["playlist"] = Json::array_t{selected};
        send("create", "POST", "/v1/rooms", json(body));
        break;
    }
    case A::JoinRoom:
        if (safe_id(a.value)) send("join", "POST", "/v1/rooms/" + a.value + "/join", "{}");
        break;
    case A::JoinCode:
        body["code"] = a.value; send("join", "POST", "/v1/rooms/join-code", json(body)); break;
    case A::CreateParty: send("party", "POST", "/v1/parties", "{}"); break;
    case A::JoinParty:
        body["code"] = a.value; send("party", "POST", "/v1/parties/join", json(body)); break;
    case A::LeaveParty: send("party", "DELETE", "/v1/parties/leave"); break;
    case A::SetPartyReady:
        body["ready"] = !m_view.party.ready; send("party_ready", "POST", "/v1/parties/ready", json(body)); break;
    case A::ToggleRaceMenu: m_view.race_menu_open = !m_view.race_menu_open; break;
    case A::Retry: network.request_retry(); break;
    case A::LeaveMatch:
    case A::LeaveRoom:
        if (!m_room_id.empty()) {
            m_content.cancel(++m_content_generation);
            m_prepared_manifest.clear(); m_approved_metadata = {}; m_content_failed = false;
            network.shutdown(); send("leave_room", "DELETE", room_path + "/leave");
        }
        break;
    case A::SetReady:
        body["ready"] = !m_view.lobby.ready;
        if (!m_room_id.empty()) send(m_view.lobby.ready ? "unready" : "ready", "POST", room_path + "/ready", json(body));
        break;
    case A::StartMatch:
        if (!m_room_id.empty()) send("start", "POST", room_path + "/start", "{}");
        break;
    case A::SelectMap:
    case A::RandomMap:
    case A::TogglePrivacy:
    case A::SetMode: {
        std::string selected_map = a.kind == A::SelectMap ? a.value : m_selected_map;
        if (a.kind == A::SelectMap || a.kind == A::RandomMap) {
            if (!m_view.actions_available || !m_view.lobby.owner || !m_view.lobby.editable) {
                m_view.error = "Only the room owner can change maps while the room is waiting.";
                break;
            }
        }
        if (a.kind == A::RandomMap) {
            std::string current_id;
            if (const auto current = m_catalog.find(m_selected_map); current != m_catalog.end()) current_id = current->second.id;
            std::vector<std::string> candidates;
            std::vector<std::string> seen_ids;
            for (const auto& map : m_view.maps) {
                const auto approved = m_catalog.find(map.id);
                if (approved == m_catalog.end() || !safe_id(approved->second.id) || approved->second.id == current_id ||
                    std::find(seen_ids.begin(), seen_ids.end(), approved->second.id) != seen_ids.end()) continue;
                seen_ids.push_back(approved->second.id);
                candidates.push_back(approved->first);
            }
            if (candidates.empty()) {
                m_view.error = current_id.empty() ? "No valid approved map is available to choose." : "No other approved map is available.";
                break;
            }
            static std::mt19937 random{std::random_device{}()};
            selected_map = candidates[std::uniform_int_distribution<size_t>(0, candidates.size() - 1)(random)];
            m_view.status = "Choosing a different approved map…";
        }
        const auto it = m_catalog.find(selected_map);
        if (it == m_catalog.end() || m_room_id.empty()) break;
        Json selected; selected["id"] = it->second.id; selected["revision"] = it->second.revision;
        body["name"] = m_room_name;
        body["public"] = a.kind == A::TogglePrivacy ? m_view.lobby.private_room : !m_view.lobby.private_room;
        body["mode"] = (a.kind == A::SetMode ? a.rules : m_view.lobby.rules) == NativeMenu::Rules::OneLife ? "one_life" : "retry";
        body["playlist"] = Json::array_t{selected};
        send("settings", "PUT", room_path + "/settings", json(body));
        break;
    }
    case A::SuggestMap:
    case A::VoteMap: {
        const auto it = m_catalog.find(a.value);
        if (it == m_catalog.end() || m_room_id.empty()) break;
        body["id"] = it->second.id; body["revision"] = it->second.revision;
        send("vote", "POST", room_path + (a.kind == A::VoteMap ? "/vote" : "/suggest"), json(body));
        break;
    }
    default: break;
    }
}

void MenuManager::response(NetworkManager& network, const PlatformClient::Response& reply) {
    if (!m_view.open || reply.generation != m_platform.generation()) return;
    if (m_leaving) { if (reply.tag == "exit") finish_leave(); return; }
    Json value;
    const bool invalid = !reply.body.empty() && static_cast<bool>(glz::read_json(value, reply.body));
    if (reply.tag != "catalog" && reply.tag != "directory" && reply.tag != "me" && reply.tag != "auth") m_mutating = false;
    if (!reply.error.empty() || invalid || reply.status < 200 || reply.status >= 300) {
        m_view.error = !reply.error.empty() ? reply.error : invalid ? "The service returned an invalid response." : text(value, "error");
        if (m_view.error.empty()) m_view.error = "The service request failed.";
        if (reply.status == 401) {
            m_authenticated = false;
            m_platform.close();
            network.shutdown();
            m_room_id.clear();
            m_worker_id.clear();
            m_view.lobby = {};
            m_view.screen = NativeMenu::Screen::Browser;
            m_view.status = "Steam authentication expired. Leave and open Multiplayer to reconnect.";
        }
        if (reply.tag == "queue") m_queued = false;
        return;
    }
    // Background polls must not erase actionable download or command failures.
    if (reply.tag != "catalog" && reply.tag != "directory" && reply.tag != "me") m_view.error.clear();
    if (reply.tag == "auth") {
        const auto token = text(value, "access_token");
        m_player_id = text(value, "player_id");
        if (token.empty() || m_player_id != m_identity.steam_id()) { m_view.error = "The service returned an invalid Steam identity."; return; }
        m_platform.set_token(token); m_authenticated = true;
        m_view.status = "Choose a race or create a custom match.";
        refresh();
        return;
    }
    if (reply.tag == "catalog") {
        const auto& maps = field(value, "maps");
        m_catalog.clear(); m_view.maps.clear();
        if (maps.is_array()) for (const auto& map : maps.get_array()) {
            if (m_catalog.size() >= 512) break;
            auto id = text(map, "id"), revision = text(map, "revision");
            if (id.empty() || revision.empty() || id.size() > 128 || revision.size() > 128) continue;
            const auto key = id + "@" + revision;
            auto name = text(map, "display_name");
            if (name.empty()) name = id;
            m_catalog[key] = {id, revision, name, json(map)};
            m_view.maps.push_back({key, name});
        }
        return;
    }
    if (reply.tag == "directory") {
        m_view.rooms.clear();
        const auto& rooms = field(value, "rooms");
        if (rooms.is_array()) for (const auto& room : rooms.get_array()) {
            if (m_view.rooms.size() >= 128) break;
            NativeMenu::Room item;
            item.id = text(room, "id"); item.name = text(room, "name"); item.mode = text(room, "mode"); item.phase = text(room, "phase");
            item.players = number(room, "players"); item.max_players = number(room, "capacity");
            const auto& playlist = field(room, "playlist");
            if (playlist.is_array() && !playlist.get_array().empty()) item.map = text(playlist.get_array().front(), "display_name");
            if (safe_id(item.id)) m_view.rooms.push_back(std::move(item));
        }
        return;
    }
    if (reply.tag == "cancel_queue") { m_queued = false; network.shutdown(); }
    if (reply.tag == "leave_room" || reply.tag == "cancel_queue") {
        m_room_id.clear(); m_worker_id.clear(); m_view.lobby = {}; m_view.screen = NativeMenu::Screen::Browser;
        m_view.status = "Choose a race or create a custom match.";
    }
    if (reply.tag == "ready") { m_view.lobby.ready = true; network.set_ready_intent(true); }
    if (reply.tag == "unready") { m_view.lobby.ready = false; network.set_ready_intent(false); }
    if (reply.tag == "me") {
        const auto& party = field(value, "party");
        m_view.party = {};
        if (party.is_object()) {
            m_view.party.active = true; m_view.party.leader = text(party, "leader") == m_player_id;
            m_view.party.code = text(party, "invite_code");
            m_view.party.ready = boolean(party, "own_ready");
            const auto& players = field(party, "players");
            m_view.party.members = players.is_array() ? static_cast<uint32_t>(players.get_array().size()) : 0;
        }
    }
    const auto& room = field(value, "room");
    if (room.is_object()) {
        const auto id = text(room, "id");
        if (!safe_id(id)) { m_view.error = "The service returned an invalid room."; return; }
        m_queued = false; m_room_id = id; m_room_name = text(room, "name");
        auto& lobby = m_view.lobby;
        lobby.active = true; lobby.id = id; lobby.name = m_room_name;
        lobby.players = number(room, "players"); lobby.max_players = number(room, "capacity");
        lobby.owner = text(value, "owner_id") == m_player_id;
        lobby.private_room = !boolean(room, "public");
        lobby.editable = text(room, "phase") == "waiting";
        m_view.join_code = text(value, "join_code");
        if (m_view.join_code.empty()) m_view.join_code = text(room, "join_code");
        lobby.can_start = lobby.owner && boolean(value, "can_start");
        if (reply.tag == "me") {
            lobby.ready = boolean(value, "own_ready");
            network.set_ready_intent(lobby.ready);
        }
        lobby.rules = text(room, "mode") == "one_life" ? NativeMenu::Rules::OneLife : NativeMenu::Rules::Retry;
        const auto& playlist = field(room, "playlist");
        std::string manifest;
        if (playlist.is_array() && !playlist.get_array().empty()) {
            const auto& map = playlist.get_array().front();
            m_selected_map = text(map, "id") + "@" + text(map, "revision");
            lobby.map_id = m_selected_map;
            manifest = json(map);
        }
        m_view.screen = NativeMenu::Screen::Lobby;
        m_view.status = "Room: " + m_room_name + " · " + text(room, "phase");
        const auto& worker = field(room, "worker");
        const auto token = text(value, "admission_token");
        const auto instance = text(worker, "instance_id");
        const auto ip = text(worker, "ip");
        const auto port = number(worker, "port");
        // Only authenticated master assignments can select an ENet endpoint.
        if (!token.empty() && !network.is_active() && instance != m_worker_id && port > 0 && port <= 65535 && !ip.empty()) {
            m_worker_id = instance;
            if (!network.initialize(ip, static_cast<uint16_t>(port), m_display_name, token)) m_view.error = network.get_last_error();
            m_prepared_manifest.clear();
        }
        prepare_content(network, manifest);
    } else if (reply.tag == "me" && !m_room_id.empty() && !m_mutating) {
        m_content.cancel(++m_content_generation);
        m_prepared_manifest.clear(); m_approved_metadata = {}; m_content_failed = false;
        network.shutdown(); m_room_id.clear(); m_worker_id.clear(); m_view.lobby = {}; m_view.screen = NativeMenu::Screen::Browser;
        m_view.status = "The lobby has closed. Choose a race or create a custom match.";
    }
    if (reply.tag != "me") m_next_poll = {};
}

void MenuManager::update(NetworkManager& network) {
    for (const auto& a : m_native.take_actions()) action(network, a);
    if (m_view.open) {
        const auto now = std::chrono::steady_clock::now();
        for (const auto& reply : m_platform.take_responses()) response(network, reply);
        for (const auto& result : m_content.take_results()) {
            if (m_leaving || result.request_generation != m_content_generation || result.sha256 != m_approved_metadata.content_hash) continue;
            if (!result.error.empty()) { m_content_failed = true; m_view.error = result.error; continue; }
            if (result.path.empty() || result.native_path.empty()) { m_content_failed = true; m_view.error = "Verified content has no native level file."; continue; }
            const auto path = result.path.u8string();
            m_approved_metadata.cache_path.assign(reinterpret_cast<const char*>(path.data()), path.size());
            const auto native_path = result.native_path.u8string();
            m_approved_metadata.native_path.assign(reinterpret_cast<const char*>(native_path.data()), native_path.size());
            m_approved_metadata.native_id = m_approved_metadata.custom_content ? "runwaymp-" + result.sha256 : m_approved_metadata.id;
            m_approved_metadata.content_verified = true;
            network.set_approved_map(m_approved_metadata);
            m_view.status = "Map content verified. Loading and preparing the race…";
        }
        if (m_leaving && now >= m_leave_deadline) finish_leave();
        if (!m_leaving && m_platform.active()) {
            if (!m_auth_sent && m_identity.poll() == RunwayMP::SteamIdentity::State::Ready) {
                Json proof; proof["ticket"] = m_identity.ticket_hex(); proof["steam_id"] = m_identity.steam_id();
                m_auth_sent = send("auth", "POST", "/v1/auth", json(proof));
            }
            if (!m_authenticated && m_identity.poll() == RunwayMP::SteamIdentity::State::Failed) m_view.error = m_identity.error();
            if (!m_authenticated && now >= m_auth_deadline && m_view.error.empty()) m_view.error = "Steam authentication timed out. Leave and retry Multiplayer.";
            if (m_authenticated) {
                refresh_display_name(network);
                if (now >= m_next_poll && !m_mutating) refresh();
                if (network.get_state() == NetworkManager::State::Failed) m_view.error = network.get_last_error();
                if (network.is_managed_match()) {
                    if (network.match_phase() == 3 || network.match_phase() == 4) {
                        m_view.status = network.clock_ready() ? "Starting in " + seconds_text(network.phase_remaining_seconds()) + " s" : "Synchronizing the race clock…";
                    } else if (network.match_phase() == 5) {
                        m_view.screen = NativeMenu::Screen::Racing;
                        m_view.status = network.clock_ready() ? "Race " + seconds_text(network.race_time_seconds()) + " s · " + m_game_status : "Clock synchronization stale; waiting for the server.";
                    } else if (network.match_phase() == 6) {
                        m_view.screen = NativeMenu::Screen::Results;
                        m_view.status = "Round complete. Vote for the next approved map.";
                    } else if (!m_game_status.empty()) m_view.status = m_game_status;
                }
            }
        }
    }
    const bool available = m_authenticated && !m_leaving && !m_mutating && !m_faulted;
    m_view.actions_available = available;
    m_view.refresh_available = available;
    m_view.quick_play_available = available && !m_queued && m_room_id.empty() && (!m_view.party.active || m_view.party.leader);
    m_view.create_room_available = m_view.quick_play_available && !m_catalog.empty();
    m_view.join_code_available = m_view.quick_play_available;
    m_view.party_available = available && m_room_id.empty();
    m_view.name = m_display_name;
    m_view.queued = m_queued;
    m_native.update(m_view);
}

void MenuManager::publish(const NetworkManager&, const std::string&, uint32_t, const std::string& game_status) {
    m_game_status = game_status;
}
void MenuManager::report_fault(const std::string& error) {
    m_faulted = true;
    m_platform.close();
    m_identity.cancel();
    m_view.error = error;
}
