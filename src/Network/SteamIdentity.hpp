#pragma once

#include <cstdint>
#include <mutex>
#include <utility>
#include <string>
#include <vector>

namespace RunwayMP {

// Borrows Neodash's already-initialized Steam API.  It deliberately never
// initializes, shuts down, or pumps Steam callbacks: the game owns all three.
class SteamIdentity {
public:
    enum class State : uint8_t { Idle, Pending, Ready, Failed, Cancelled };

    SteamIdentity();
    ~SteamIdentity();
    SteamIdentity(const SteamIdentity&) = delete;
    SteamIdentity& operator=(const SteamIdentity&) = delete;

    // Public calls stay on the game thread. Steam may dispatch responses on
    // Neodash's online thread; a bounded mailbox transfers those to poll().
    bool begin();
    // Explicit local-platform test identity. This never touches Steam and is
    // only selected by the loopback-only development client configuration.
    bool begin_local_dev(std::string player_id);
    State poll();
    std::string steam_id() const;
    std::string ticket_hex() const;
    std::string error() const;
    void cancel();

private:
    struct Callback;
    void on_ticket_response(uint32_t handle, int result);
    bool resolve_api();
    bool on_owner_thread() const noexcept;
    void release_steam_resources();
    void clear_ticket();

    Callback* m_callback{};
    void* m_steam_user{};
    uint32_t m_ticket_handle{};
    bool m_callback_registered{};
    std::vector<uint8_t> m_ticket;
    std::string m_steam_id;
    std::string m_error;
    State m_state{State::Idle};
    uint32_t m_owner_thread{};
    std::mutex m_response_mutex;
    std::vector<std::pair<uint32_t, int>> m_responses;
};

} // namespace RunwayMP
