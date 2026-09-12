#define WIN32_LEAN_AND_MEAN
#include <Windows.h>

#include <array>
#include <atomic>
#include <cstdint>
#include <mutex>
#include <thread>

namespace {
struct Callback {
    virtual void Run(void* data) = 0;
    virtual void Run(void* data, bool, uint64_t) = 0;
    virtual int GetCallbackSizeBytes() = 0;
};

std::mutex g_mutex;
Callback* g_callback{};
std::atomic_uint32_t g_next_handle{100};
std::atomic_uint32_t g_cancelled{};
std::atomic_uint32_t g_registered{};
constexpr uint64_t SteamId = 76561198000000001ull;
}

extern "C" {
__declspec(dllexport) void* __cdecl SteamInternal_FindOrCreateUserInterface(int user, const char*) { return user == 7 ? reinterpret_cast<void*>(1) : nullptr; }
__declspec(dllexport) int __cdecl SteamAPI_GetHSteamUser() { return 7; }
__declspec(dllexport) bool __cdecl SteamAPI_ISteamUser_BLoggedOn(void* user) { return user == reinterpret_cast<void*>(1); }
__declspec(dllexport) uint64_t __cdecl SteamAPI_ISteamUser_GetSteamID(void*) { return SteamId; }
__declspec(dllexport) uint32_t __cdecl SteamAPI_ISteamUser_GetAuthSessionTicket(void*, void* buffer, int buffer_size, uint32_t* size) {
    if (!buffer || buffer_size < 4 || !size) return 0;
    static constexpr std::array<uint8_t, 4> ticket{0xde, 0xad, 0xbe, 0xef};
    std::memcpy(buffer, ticket.data(), ticket.size());
    *size = static_cast<uint32_t>(ticket.size());
    return g_next_handle.load();
}
__declspec(dllexport) void __cdecl SteamAPI_ISteamUser_CancelAuthTicket(void*, uint32_t handle) { g_cancelled.store(handle); }
__declspec(dllexport) void __cdecl SteamAPI_RegisterCallback(void* callback, int) {
    std::lock_guard lock(g_mutex);
    g_callback = static_cast<Callback*>(callback);
    ++g_registered;
}
__declspec(dllexport) void __cdecl SteamAPI_UnregisterCallback(void* callback) {
    std::lock_guard lock(g_mutex);
    if (g_callback == callback) g_callback = nullptr;
}

__declspec(dllexport) void __cdecl FakeSteam_SetNextHandle(uint32_t handle) { g_next_handle.store(handle); }
__declspec(dllexport) uint32_t __cdecl FakeSteam_CancelledHandle() { return g_cancelled.load(); }
__declspec(dllexport) uint32_t __cdecl FakeSteam_RegisteredCount() { return g_registered.load(); }
__declspec(dllexport) void __cdecl FakeSteam_DispatchOnThread(uint32_t handle, uint32_t result) {
    std::thread([handle, result] {
        Callback* callback{};
        { std::lock_guard lock(g_mutex); callback = g_callback; }
        if (callback) {
            const std::array<uint32_t, 2> response{handle, result};
            callback->Run(const_cast<uint32_t*>(response.data()));
        }
    }).join();
}
}
