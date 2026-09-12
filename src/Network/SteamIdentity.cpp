#include "SteamIdentity.hpp"

#include <Windows.h>

#include <array>
#include <charconv>
#include <limits>
#include <algorithm>

namespace RunwayMP {
namespace {
constexpr int kGetAuthSessionTicketResponse = 163;
constexpr int kEResultOK = 1;
constexpr size_t kMaxTicketBytes = 8192;

// Steam v1.47's public C exports use the pre-SteamNetworkingIdentity overload.
// Keeping these declarations private avoids a Steam SDK build dependency and
// prevents this module from initializing a second Steam client context.
using FindUserInterface = void* (__cdecl *)(int, const char*);
using GetHSteamUser = int (__cdecl *)();
using IsLoggedOn = bool (__cdecl *)(void*);
using GetSteamID = uint64_t (__cdecl *)(void*);
using GetAuthSessionTicket = uint32_t (__cdecl *)(void*, void*, int, uint32_t*);
using CancelAuthTicket = void (__cdecl *)(void*, uint32_t);
using RegisterCallback = void (__cdecl *)(void*, int);
using UnregisterCallback = void (__cdecl *)(void*);

struct SteamApi {
    FindUserInterface find_user_interface{};
    GetHSteamUser get_hsteam_user{};
    IsLoggedOn is_logged_on{};
    GetSteamID get_steam_id{};
    GetAuthSessionTicket get_auth_session_ticket{};
    CancelAuthTicket cancel_auth_ticket{};
    RegisterCallback register_callback{};
    UnregisterCallback unregister_callback{};
};

SteamApi& api() { static SteamApi value; return value; }

template <typename T>
bool load(HMODULE module, T& target, const char* name) {
    target = reinterpret_cast<T>(GetProcAddress(module, name));
    return target != nullptr;
}

bool load_api() {
    auto& value = api();
    if (value.find_user_interface && value.get_hsteam_user && value.is_logged_on &&
        value.get_steam_id && value.get_auth_session_ticket && value.cancel_auth_ticket &&
        value.register_callback && value.unregister_callback) return true;
    // The game has already loaded this exact DLL. Never LoadLibrary here:
    // loading another copy can create a separate, invalid Steam API context.
    const HMODULE module = GetModuleHandleW(L"steam_api64.dll");
    if (!module) return false;
    SteamApi resolved{};
    if (!load(module, resolved.find_user_interface, "SteamInternal_FindOrCreateUserInterface") ||
        !load(module, resolved.get_hsteam_user, "SteamAPI_GetHSteamUser") ||
        !load(module, resolved.is_logged_on, "SteamAPI_ISteamUser_BLoggedOn") ||
        !load(module, resolved.get_steam_id, "SteamAPI_ISteamUser_GetSteamID") ||
        !load(module, resolved.get_auth_session_ticket, "SteamAPI_ISteamUser_GetAuthSessionTicket") ||
        !load(module, resolved.cancel_auth_ticket, "SteamAPI_ISteamUser_CancelAuthTicket") ||
        !load(module, resolved.register_callback, "SteamAPI_RegisterCallback") ||
        !load(module, resolved.unregister_callback, "SteamAPI_UnregisterCallback")) return false;
    value = resolved;
    return true;
}

bool valid_local_dev_id(const std::string& value) {
    return value.size() >= 7 && value.size() <= 32 && value.starts_with("local-") &&
        std::all_of(value.begin() + 6, value.end(), [](unsigned char c) {
            return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
                   (c >= '0' && c <= '9') || c == '_' || c == '-';
        });
}

} // namespace

struct SteamIdentity::Callback {
    explicit Callback(SteamIdentity& owner) : owner(owner) {}
    virtual void Run(void* data) {
        const auto* response = static_cast<const uint32_t*>(data);
        if (response) owner.on_ticket_response(response[0], static_cast<int>(response[1]));
    }
    virtual void Run(void* data, bool, uint64_t) { Run(data); }
    virtual int GetCallbackSizeBytes() { return 8; }

    int flags{};
    int callback{kGetAuthSessionTicketResponse};
    SteamIdentity& owner;
};

SteamIdentity::SteamIdentity() : m_callback(new Callback(*this)) {}

SteamIdentity::~SteamIdentity() {
    // Mod teardown can happen on a loader thread. Unregister before releasing
    // the callback object's vtable so Steam cannot retain a dangling pointer.
    release_steam_resources();
    delete m_callback;
}

bool SteamIdentity::resolve_api() {
    if (!load_api()) { m_error = "Neodash's Steam API is unavailable"; return false; }
    const auto& value = api();
    const int user = value.get_hsteam_user();
    if (!user) { m_error = "Steam has no active game session. Launch Neodash from your Steam library."; return false; }
    // SteamUser020 ships with Neodash's Steamworks 1.47 runtime. Do not fall
    // back to a guessed older interface: a mismatched vtable is unsafe.
    m_steam_user = value.find_user_interface(user, "SteamUser020");
    if (!m_steam_user) { m_error = "Neodash's Steam user interface is unavailable. Restart the game through Steam."; return false; }
    if (!value.is_logged_on(m_steam_user)) { m_error = "Steam is offline. Reconnect Steam, then reopen Multiplayer."; return false; }
    const auto steam_id = value.get_steam_id(m_steam_user);
    if (steam_id == 0) { m_error = "Steam did not provide a player identity"; return false; }
    std::array<char, 32> decimal{};
    const auto [end, conversion_error] = std::to_chars(decimal.data(), decimal.data() + decimal.size(), steam_id);
    if (conversion_error != std::errc{}) { m_error = "Steam identity conversion failed"; return false; }
    m_steam_id.assign(decimal.data(), end);
    return true;
}

bool SteamIdentity::begin() {
    if (m_owner_thread != 0 && !on_owner_thread()) {
        return false;
    }
    m_owner_thread = GetCurrentThreadId();
    cancel();
    m_error.clear();
    m_steam_id.clear();
    m_state = State::Idle;
    if (!resolve_api()) { m_state = State::Failed; return false; }

    auto& value = api();
    value.register_callback(m_callback, kGetAuthSessionTicketResponse);
    m_callback_registered = true;
    m_ticket.resize(kMaxTicketBytes);
    uint32_t ticket_size{};
    m_ticket_handle = value.get_auth_session_ticket(
        m_steam_user, m_ticket.data(), static_cast<int>(m_ticket.size()), &ticket_size);
    if (m_ticket_handle == 0 || ticket_size == 0 || ticket_size > m_ticket.size()) {
        value.unregister_callback(m_callback);
        m_callback_registered = false;
        m_ticket_handle = 0;
        clear_ticket();
        m_error = "Steam refused the authentication ticket";
        m_state = State::Failed;
        return false;
    }
    m_ticket.resize(ticket_size);
    m_state = State::Pending;
    return true;
}

bool SteamIdentity::begin_local_dev(std::string player_id) {
    if (m_owner_thread != 0 && !on_owner_thread()) return false;
    m_owner_thread = GetCurrentThreadId();
    release_steam_resources();
    m_error.clear();
    m_steam_id.clear();
    if (!valid_local_dev_id(player_id)) {
        m_error = "The local development identity is invalid";
        m_state = State::Failed;
        return false;
    }
    m_steam_id = std::move(player_id);
    static uint32_t local_dev_sequence{};
    const auto proof = std::string{"runwaymp-local:"} + m_steam_id + ":" +
        std::to_string(GetTickCount64()) + ":" + std::to_string(++local_dev_sequence);
    m_ticket.assign(proof.begin(), proof.end());
    m_state = State::Ready;
    return true;
}

void SteamIdentity::on_ticket_response(uint32_t handle, int result) {
    // Do not access game-thread state from Steam's callback thread. Tickets
    // requested by the base game share this callback ID, so match in poll().
    const std::lock_guard lock(m_response_mutex);
    if (m_responses.size() == 32) m_responses.erase(m_responses.begin());
    m_responses.emplace_back(handle, result);
}

std::string SteamIdentity::ticket_hex() const {
    if (!on_owner_thread() || m_state != State::Ready || m_ticket.empty()) return {};
    static constexpr char hex[] = "0123456789abcdef";
    std::string encoded;
    encoded.resize(m_ticket.size() * 2);
    for (size_t i = 0; i < m_ticket.size(); ++i) {
        encoded[2 * i] = hex[m_ticket[i] >> 4];
        encoded[2 * i + 1] = hex[m_ticket[i] & 0x0f];
    }
    return encoded;
}

SteamIdentity::State SteamIdentity::poll() {
    if (!on_owner_thread()) return State::Failed;
    std::vector<std::pair<uint32_t, int>> responses;
    { const std::lock_guard lock(m_response_mutex); responses.swap(m_responses); }
    for (const auto& [handle, result] : responses) {
        if (m_state != State::Pending || handle != m_ticket_handle) continue;
        if (result == kEResultOK) m_state = State::Ready;
        else {
            clear_ticket();
            m_error = "Steam rejected the authentication ticket request";
            m_state = State::Failed;
        }
    }
    return m_state;
}

std::string SteamIdentity::steam_id() const {
    return on_owner_thread() ? m_steam_id : std::string{};
}

std::string SteamIdentity::error() const {
    return on_owner_thread() ? m_error : std::string{};
}

bool SteamIdentity::on_owner_thread() const noexcept {
    return m_owner_thread != 0 && m_owner_thread == GetCurrentThreadId();
}

void SteamIdentity::clear_ticket() {
    m_ticket.clear();
    m_ticket.shrink_to_fit();
}

void SteamIdentity::cancel() {
    if (!on_owner_thread()) return;
    release_steam_resources();
}

void SteamIdentity::release_steam_resources() {
    if (m_callback_registered && m_callback && api().unregister_callback) {
        api().unregister_callback(m_callback);
        m_callback_registered = false;
    }
    if (m_ticket_handle != 0 && m_steam_user && api().cancel_auth_ticket) {
        api().cancel_auth_ticket(m_steam_user, m_ticket_handle);
    }
    m_ticket_handle = 0;
    { const std::lock_guard lock(m_response_mutex); m_responses.clear(); }
    clear_ticket();
    m_steam_user = nullptr;
    if (m_state == State::Pending || m_state == State::Ready) m_state = State::Cancelled;
}

} // namespace RunwayMP
