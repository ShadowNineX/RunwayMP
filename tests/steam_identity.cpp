#define WIN32_LEAN_AND_MEAN
#include <Windows.h>

#include "Network/SteamIdentity.hpp"

#include <array>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <string>

namespace {
void require(bool value, const char* message) {
    if (!value) { std::fputs(message, stderr); std::fputc('\n', stderr); std::exit(1); }
}

template <typename T>
T export_from(HMODULE module, const char* name) {
    const auto value = reinterpret_cast<T>(GetProcAddress(module, name));
    require(value != nullptr, name);
    return value;
}
}

int main() {
    std::array<wchar_t, MAX_PATH> executable{};
    require(GetModuleFileNameW(nullptr, executable.data(), static_cast<DWORD>(executable.size())) != 0, "could not find test executable");
    const auto fake_path = std::filesystem::path(executable.data()).parent_path() / L"steam_api64.dll";
    const HMODULE fake = LoadLibraryW(fake_path.c_str());
    require(fake != nullptr, "could not load isolated fake steam_api64.dll");
    using SetNextHandle = void (__cdecl *)(uint32_t);
    using DispatchOnThread = void (__cdecl *)(uint32_t, uint32_t);
    using CancelledHandle = uint32_t (__cdecl *)();
    using RegisteredCount = uint32_t (__cdecl *)();
    const auto set_next_handle = export_from<SetNextHandle>(fake, "FakeSteam_SetNextHandle");
    const auto dispatch_on_thread = export_from<DispatchOnThread>(fake, "FakeSteam_DispatchOnThread");
    const auto cancelled_handle = export_from<CancelledHandle>(fake, "FakeSteam_CancelledHandle");
    const auto registered_count = export_from<RegisteredCount>(fake, "FakeSteam_RegisteredCount");

    RunwayMP::SteamIdentity identity;
    set_next_handle(100);
    require(identity.begin(), "Steam ticket request did not begin");
    require(identity.poll() == RunwayMP::SteamIdentity::State::Pending, "ticket was not pending before callback");
    require(identity.steam_id() == "76561198000000001", "Steam ID did not cross the API boundary");
    require(registered_count() == 1, "Steam callback was not registered");

    dispatch_on_thread(999, 1);
    require(identity.poll() == RunwayMP::SteamIdentity::State::Pending, "unrelated Steam ticket callback completed this request");
    dispatch_on_thread(100, 2);
    require(identity.poll() == RunwayMP::SteamIdentity::State::Failed, "failed Steam callback was not reported on owner thread");
    require(identity.ticket_hex().empty(), "failed ticket remained readable");
    require(!identity.error().empty(), "failed Steam ticket lacked an error");

    set_next_handle(200);
    require(identity.begin(), "retry ticket request did not begin");
    dispatch_on_thread(100, 1);
    require(identity.poll() == RunwayMP::SteamIdentity::State::Pending, "stale callback completed retry ticket");
    dispatch_on_thread(200, 1);
    require(identity.poll() == RunwayMP::SteamIdentity::State::Ready, "worker-thread success callback did not reach owner poll");
    require(identity.ticket_hex() == "deadbeef", "ready ticket content was not retained");

    identity.cancel();
    require(identity.poll() == RunwayMP::SteamIdentity::State::Cancelled, "cancellation did not clear ready request");
    require(cancelled_handle() == 200, "cancellation did not release current Steam ticket");
    dispatch_on_thread(200, 1);
    require(identity.poll() == RunwayMP::SteamIdentity::State::Cancelled, "callback after cancellation revived request");

    set_next_handle(300);
    require(identity.begin(), "ticket request did not restart after cancellation");
    dispatch_on_thread(300, 1);
    require(identity.poll() == RunwayMP::SteamIdentity::State::Ready, "retry after cancellation did not complete");
    require(identity.begin_local_dev("local-test"), "local development identity did not start");
    require(identity.steam_id() == "local-test", "local development identity did not cross the API boundary");
    require(identity.ticket_hex().size() > std::string{"runwaymp-local:local-test:"}.size() * 2, "local development proof was empty");
    identity.cancel();
    return 0;
}
