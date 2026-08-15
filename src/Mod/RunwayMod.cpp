#include "RunwayMod.hpp"
#include <Helpers/String.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <DynamicOutput/DynamicOutput.hpp>
#include <Unreal/Hooks/Hooks.hpp>

RunwayMod::RunwayMod() : CppUserModBase() {
  ModName = STR("RunwayMP");
  ModVersion = STR("1.0.0");
  ModDescription = STR("NeoDash Multiplayer Mod");
  ModAuthors = STR("Antigravity");
}

RunwayMod::~RunwayMod() { m_net_mgr.shutdown(); }

auto RunwayMod::on_unreal_init() -> void {
  m_unreal_initialized = true;
  RC::Output::send(STR("[RunwayMP] on_unreal_init fired! Engine initialized.\n"));
}

auto RunwayMod::on_program_start() -> void {
  RC::Output::send(STR("[RunwayMP] on_program_start fired!\n"));
}

static void SafeUpdateManagers(MenuManager& menu_mgr, EntityManager& entity_mgr, NetworkManager& net_mgr) {
  __try {
    menu_mgr.update(net_mgr);
    entity_mgr.update(net_mgr);
  } __except (EXCEPTION_EXECUTE_HANDLER) {
  }
}

auto RunwayMod::on_update() -> void {
  if (!m_unreal_initialized)
    return;

  static thread_local bool b_in_update = false;
  if (b_in_update)
    return;
  b_in_update = true;
  struct ScopeGuard {
    bool &f;
    ScopeGuard(bool &flag) : f(flag) {}
    ~ScopeGuard() { f = false; }
  } guard(b_in_update);

  SafeUpdateManagers(m_menu_mgr, m_entity_mgr, m_net_mgr);
}

auto RunwayMod::on_cpp_mods_loaded() -> void {
  RC::Output::send(STR("[RunwayMP] on_cpp_mods_loaded fired!\n"));
}

auto RunwayMod::on_ui_init() -> void {
}
