#include <Windows.h>

#include <glaze/glaze.hpp>

#include <array>
#include <charconv>
#include <chrono>
#include <cstring>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <optional>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

struct Request { std::string ticket; std::string claimed_steam_id; };
struct Response { bool valid{}; std::string steam_id; std::string error; };

template <> struct glz::meta<Request> {
    using T = Request;
    static constexpr auto value = glz::object("ticket", &T::ticket, "claimed_steam_id", &T::claimed_steam_id);
};
template <> struct glz::meta<Response> {
    using T = Response;
    static constexpr auto value = glz::object("valid", &T::valid, "steam_id", &T::steam_id, "error", &T::error);
};

namespace {
constexpr uint32_t kRunwayAppID = 1514950;
constexpr int kValidateAuthTicketResponse = 143; // k_iSteamUserCallbacks + 43
constexpr int kBeginAuthSessionOK = 0;
constexpr int kAuthSessionResponseOK = 0;
constexpr size_t kMaxRequestBytes = 64 << 10;
constexpr size_t kMaxTicketBytes = 8192;

void reply(bool valid, std::string steam_id = {}, std::string error = {}) {
    std::string json;
    const auto result = glz::write_json(Response{valid, std::move(steam_id), std::move(error)}, json);
    if (result) { std::cout << R"({"valid":false,"steam_id":"","error":"response encoding failed"})" << std::endl; return; }
    std::cout << json << std::endl;
}

bool valid_steam_id(std::string_view value) {
    if (value.size() != 17 || !value.starts_with("7656119")) return false;
    for (const auto c : value) if (c < '0' || c > '9') return false;
    return true;
}

std::optional<std::vector<uint8_t>> decode_base64(std::string_view text) {
    if (text.empty() || text.size() > ((kMaxTicketBytes + 2) / 3) * 4 || text.size() % 4 != 0) return std::nullopt;
    std::array<int8_t, 256> table{};
    table.fill(-1);
    for (int i = 0; i < 26; ++i) { table[static_cast<uint8_t>('A' + i)] = static_cast<int8_t>(i); table[static_cast<uint8_t>('a' + i)] = static_cast<int8_t>(26 + i); }
    for (int i = 0; i < 10; ++i) table[static_cast<uint8_t>('0' + i)] = static_cast<int8_t>(52 + i);
    table[static_cast<uint8_t>('+')] = 62; table[static_cast<uint8_t>('/')] = 63;
    std::vector<uint8_t> decoded;
    decoded.reserve(text.size() / 4 * 3);
    for (size_t offset = 0; offset < text.size(); offset += 4) {
        const bool pad2 = text[offset + 2] == '=';
        const bool pad3 = text[offset + 3] == '=';
        if ((pad2 && !pad3) || ((pad2 || pad3) && offset + 4 != text.size())) return std::nullopt;
        const int a = table[static_cast<uint8_t>(text[offset])];
        const int b = table[static_cast<uint8_t>(text[offset + 1])];
        const int c = pad2 ? 0 : table[static_cast<uint8_t>(text[offset + 2])];
        const int d = pad3 ? 0 : table[static_cast<uint8_t>(text[offset + 3])];
        if (a < 0 || b < 0 || c < 0 || d < 0) return std::nullopt;
        decoded.push_back(static_cast<uint8_t>((a << 2) | (b >> 4)));
        if (!pad2) decoded.push_back(static_cast<uint8_t>((b << 4) | (c >> 2)));
        if (!pad3) decoded.push_back(static_cast<uint8_t>((c << 6) | d));
    }
    if (decoded.empty() || decoded.size() > kMaxTicketBytes) return std::nullopt;
    return decoded;
}

// SteamGameServer_Init's SDK wrapper calls this export with legacy Steam
// port, game port, query port and EServerMode.
using InitServer = bool (__cdecl *)(uint32_t, uint16_t, uint16_t, uint16_t, int, const char*);
using Shutdown = void (__cdecl *)();
using RunCallbacks = void (__cdecl *)();
using GetHSteamUser = int (__cdecl *)();
using FindGameServerInterface = void* (__cdecl *)(int, const char*);
using BeginAuthSession = int (__cdecl *)(void*, const void*, int, uint64_t);
using EndAuthSession = void (__cdecl *)(void*, uint64_t);
using BLoggedOn = bool (__cdecl *)(void*);
using LogOn = void (__cdecl *)(void*, const char*);
using LogOnAnonymous = void (__cdecl *)(void*);
using EnableHeartbeats = void (__cdecl *)(void*, bool);
using SetServerText = void (__cdecl *)(void*, const char*);
using SetDedicatedServer = void (__cdecl *)(void*, bool);
using GetAppID = uint32_t (__cdecl *)(void*);
using RegisterCallback = void (__cdecl *)(void*, int);
using UnregisterCallback = void (__cdecl *)(void*);

struct SteamApi {
    HMODULE module{};
    InitServer init_server{}; Shutdown shutdown{}; RunCallbacks run_callbacks{};
    GetHSteamUser get_user{}; FindGameServerInterface find_server{};
    BeginAuthSession begin_auth{}; EndAuthSession end_auth{}; BLoggedOn logged_on{};
    LogOn log_on{}; LogOnAnonymous log_on_anonymous{}; EnableHeartbeats enable_heartbeats{};
    SetServerText set_product{}, set_mod_dir{}, set_description{};
    SetDedicatedServer set_dedicated{}; GetAppID get_app_id{};
    RegisterCallback register_callback{}; UnregisterCallback unregister_callback{};
};

template <typename T> bool load(HMODULE module, T& target, const char* name) {
    target = reinterpret_cast<T>(GetProcAddress(module, name));
    return target != nullptr;
}

std::optional<SteamApi> load_steam() {
    const char* configured = std::getenv("RUNWAYMP_STEAM_API_DLL");
    if (!configured || !*configured) return std::nullopt;
    auto module = LoadLibraryA(configured);
    if (!module) return std::nullopt;
    SteamApi api{}; api.module = module;
    if (!load(module, api.init_server, "SteamInternal_GameServer_Init") || !load(module, api.shutdown, "SteamGameServer_Shutdown") ||
        !load(module, api.run_callbacks, "SteamGameServer_RunCallbacks") || !load(module, api.get_user, "SteamGameServer_GetHSteamUser") ||
        !load(module, api.find_server, "SteamInternal_FindOrCreateGameServerInterface") ||
        !load(module, api.begin_auth, "SteamAPI_ISteamGameServer_BeginAuthSession") || !load(module, api.end_auth, "SteamAPI_ISteamGameServer_EndAuthSession") ||
        !load(module, api.logged_on, "SteamAPI_ISteamGameServer_BLoggedOn") || !load(module, api.log_on, "SteamAPI_ISteamGameServer_LogOn") ||
        !load(module, api.log_on_anonymous, "SteamAPI_ISteamGameServer_LogOnAnonymous") || !load(module, api.enable_heartbeats, "SteamAPI_ISteamGameServer_EnableHeartbeats") ||
        !load(module, api.set_product, "SteamAPI_ISteamGameServer_SetProduct") || !load(module, api.set_mod_dir, "SteamAPI_ISteamGameServer_SetModDir") ||
        !load(module, api.set_description, "SteamAPI_ISteamGameServer_SetGameDescription") || !load(module, api.set_dedicated, "SteamAPI_ISteamGameServer_SetDedicatedServer") ||
        !load(module, api.get_app_id, "SteamAPI_ISteamUtils_GetAppID") ||
        !load(module, api.register_callback, "SteamAPI_RegisterCallback") || !load(module, api.unregister_callback, "SteamAPI_UnregisterCallback")) {
        FreeLibrary(module); return std::nullopt;
    }
    return api;
}

uint16_t port_from_environment(const char* key, uint16_t fallback) {
    const char* text = std::getenv(key);
    if (!text || !*text) return fallback;
    unsigned value{};
    const auto [end, error] = std::from_chars(text, text + std::char_traits<char>::length(text), value);
    return error == std::errc{} && *end == '\0' && value <= UINT16_MAX ? static_cast<uint16_t>(value) : fallback;
}

class TicketCallback {
public:
    explicit TicketCallback(uint64_t expected) : expected(expected) {}
    virtual void Run(void* data) {
        if (!data) return;
        const auto* response = static_cast<const uint8_t*>(data);
        uint64_t steam_id{}; int32_t status{};
        std::memcpy(&steam_id, response, sizeof(steam_id));
        std::memcpy(&status, response + sizeof(steam_id), sizeof(status));
        if (steam_id == expected) { received = true; response_code = status; accepted = status == kAuthSessionResponseOK; }
    }
    virtual void Run(void* data, bool, uint64_t) { Run(data); }
    virtual int GetCallbackSizeBytes() { return 24; }

    uint8_t flags{2}; // k_ECallbackFlagsGameServer
    int callback{kValidateAuthTicketResponse};
    uint64_t expected{};
    bool received{};
    bool accepted{};
    int32_t response_code{-1};
};

struct ServerGuard {
    explicit ServerGuard(SteamApi& api) : api(api) {}
    ~ServerGuard() { if (initialized) api.shutdown(); if (api.module) FreeLibrary(api.module); }
    SteamApi& api;
    bool initialized{};
};

} // namespace

int main(int argc, char** argv) {
    if (argc != 2) { reply(false, {}, "invalid invocation"); return 2; }
    const bool probe = std::string_view(argv[1]) == "--probe-login";
    if (!probe && std::string_view(argv[1]) != "--runwaymp-steam-auth-json") { reply(false, {}, "invalid invocation"); return 2; }
    Request request;
    std::optional<std::vector<uint8_t>> ticket;
    if (!probe) {
        std::string line;
        if (!std::getline(std::cin, line) || line.size() > kMaxRequestBytes) { reply(false, {}, "invalid request"); return 2; }
        if (glz::read_json(request, line) || !valid_steam_id(request.claimed_steam_id)) { reply(false, {}, "invalid request"); return 2; }
        ticket = decode_base64(request.ticket);
        if (!ticket) { reply(false, {}, "invalid ticket"); return 2; }
    }

    // Steam reads these at game-server initialization; this helper never loads
    // a DLL unless its exact path was supplied by the deployment operator.
    const auto app_id = std::to_string(kRunwayAppID);
    SetEnvironmentVariableA("SteamAppId", app_id.c_str());
    SetEnvironmentVariableA("SteamGameId", app_id.c_str());
    auto loaded = load_steam();
    if (!loaded) { reply(false, {}, "Steam game-server runtime unavailable"); return 1; }
    SteamApi api = std::move(*loaded);
    ServerGuard guard(api);
    const auto steam_port = port_from_environment("RUNWAYMP_STEAM_PORT", 27015);
    const auto game_port = port_from_environment("RUNWAYMP_STEAM_GAME_PORT", 27016);
    const auto query_port = port_from_environment("RUNWAYMP_STEAM_QUERY_PORT", 27017);
    if (!api.init_server(0, steam_port, game_port, query_port, 3, "1.0.0.0")) { reply(false, {}, "Steam game-server initialization failed"); return 1; }
    guard.initialized = true;
    void* server = api.find_server(api.get_user(), "SteamGameServer013");
    if (!server) { reply(false, {}, "Steam game-server interface mismatch"); return 1; }
    void* utils = api.find_server(api.get_user(), "SteamUtils009");
    if (!utils || api.get_app_id(utils) != kRunwayAppID) { reply(false, {}, "Steam game-server runtime app ID mismatch"); return 1; }
    // Steam requires these properties before either form of game-server login.
    api.set_product(server, app_id.c_str());
    api.set_mod_dir(server, "Runway");
    api.set_description(server, "Neodash RunwayMP");
    api.set_dedicated(server, true);
    api.enable_heartbeats(server, false);
    if (const char* gslt = std::getenv("RUNWAYMP_STEAM_GSLT"); gslt && *gslt) api.log_on(server, gslt); else api.log_on_anonymous(server);
    const auto login_deadline = std::chrono::steady_clock::now() + std::chrono::seconds(4);
    while (!api.logged_on(server) && std::chrono::steady_clock::now() < login_deadline) { api.run_callbacks(); std::this_thread::sleep_for(std::chrono::milliseconds(10)); }
    if (!api.logged_on(server)) { reply(false, {}, "Steam game-server login timed out"); return 1; }
    // A deployment probe never returns an authenticated player identity.
    if (probe) { std::cout << "{\"runtime_ready\":true,\"logged_on\":true,\"app_id\":" << kRunwayAppID << "}" << std::endl; return 0; }

    uint64_t claimed{};
    std::from_chars(request.claimed_steam_id.data(), request.claimed_steam_id.data() + request.claimed_steam_id.size(), claimed);
    TicketCallback callback(claimed);
    api.register_callback(&callback, kValidateAuthTicketResponse);
    const int begin = api.begin_auth(server, ticket->data(), static_cast<int>(ticket->size()), claimed);
    if (begin != kBeginAuthSessionOK) { api.unregister_callback(&callback); reply(false, {}, "Steam BeginAuthSession rejected ticket (code " + std::to_string(begin) + ")"); return 1; }
    const auto auth_deadline = std::chrono::steady_clock::now() + std::chrono::seconds(4);
    while (!callback.received && std::chrono::steady_clock::now() < auth_deadline) { api.run_callbacks(); std::this_thread::sleep_for(std::chrono::milliseconds(10)); }
    api.end_auth(server, claimed);
    api.unregister_callback(&callback);
    if (!callback.received) { reply(false, {}, "Steam ticket validation timed out"); return 1; }
    if (!callback.accepted) { reply(false, {}, "Steam ticket validation rejected (code " + std::to_string(callback.response_code) + ")"); return 1; }
    reply(true, request.claimed_steam_id);
    return 0;
}
