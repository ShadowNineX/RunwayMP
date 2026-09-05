#include "RunwayMod.hpp"
#include <Helpers/String.hpp>
#include <DynamicOutput/DynamicOutput.hpp>
#include <Unreal/Hooks/Hooks.hpp>
#include <UE4SSProgram.hpp>

RunwayMod::RunwayMod() : CppUserModBase() {
    ModName = STR("RunwayMP");
    ModVersion = STR("1.6.1");
    ModDescription = STR("Neodash shared driving multiplayer");
    ModAuthors = STR("Antigravity");
    register_tab(STR("RunwayMP"), [](CppUserModBase* mod) {
        using namespace RC;
        UE4SS_ENABLE_IMGUI()
        static_cast<RunwayMod*>(mod)->m_menu_mgr.render();
    });
}

RunwayMod::~RunwayMod() {
    if (m_tick_hook_id != RC::Unreal::Hook::ERROR_ID)
        RC::Unreal::Hook::UnregisterCallback(m_tick_hook_id);
    m_net_mgr.shutdown();
}

void RunwayMod::on_unreal_init() {
    m_tick_hook_id = RC::Unreal::Hook::RegisterEngineTickPostCallback(
        [this](auto&, auto*, float, bool) { game_tick(); },
        {false, true, STR("RunwayMP"), STR("MultiplayerGameTick")});
    RC::Output::send(STR("[RunwayMP] UE game-tick synchronization registered; controls are in the RunwayMP ImGui tab.\n"));
}

// Keep SEH in a leaf wrapper; the game-tick reentrancy guard lives above it.
// Do not silently retry an access violation every frame.
static bool SafeUpdateManagers(MenuManager& menu, EntityManager& entities, NetworkManager& network) {
    __try {
        menu.update(network);
        entities.update(network);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

static void EmergencyContactCleanup(EntityManager& entities) {
    __try { entities.emergency_disable_contacts(); }
    __except (EXCEPTION_EXECUTE_HANDLER) {}
    __try { entities.emergency_restore_collision(); }
    __except (EXCEPTION_EXECUTE_HANDLER) {}
}

void RunwayMod::game_tick() {
    if (m_integration_failed) return;
    static thread_local bool in_update = false;
    if (in_update) return;
    in_update = true;
    struct ScopeGuard { bool& flag; ~ScopeGuard() { flag = false; } } guard{in_update};
    try {
        if (!SafeUpdateManagers(m_menu_mgr, m_entity_mgr, m_net_mgr)) {
            m_integration_failed = true;
            EmergencyContactCleanup(m_entity_mgr);
            m_net_mgr.shutdown();
            m_menu_mgr.report_fault("Unreal object access failed. See UE4SS.log; restart the game before reconnecting.");
            RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP] Unreal access violation: stopped synchronization.\n"));
            return;
        }
        const auto& status = m_entity_mgr.game_status();
        m_menu_mgr.publish(m_net_mgr, RC::to_string(status.level_name),
                           status.remote_visible_count, RC::to_string(status.status));
    } catch (const std::exception& error) {
        m_integration_failed = true;
        EmergencyContactCleanup(m_entity_mgr);
        m_net_mgr.shutdown();
        m_menu_mgr.report_fault(error.what());
        RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP] Integration exception: {}\n"), RC::to_wstring(error.what()));
    }
}

// UE4SS's update loop is a worker thread. Never call Unreal from here.
void RunwayMod::on_update() {}
void RunwayMod::on_program_start() {}
void RunwayMod::on_cpp_mods_loaded() {}
void RunwayMod::on_ui_init() {}
