#include "EntityManager.hpp"
#include <Unreal/World.hpp>
#include <Unreal/FSoftObjectPath.hpp>
#include <DynamicOutput/DynamicOutput.hpp>

static bool IsObjectValid(RC::Unreal::UObject *obj) {
  if (!obj)
    return false;
  constexpr auto invalid_flags = static_cast<RC::Unreal::EObjectFlags>(
      static_cast<uint32_t>(RC::Unreal::RF_BeginDestroyed) |
      static_cast<uint32_t>(RC::Unreal::RF_FinishDestroyed));
  return !obj->HasAnyFlags(invalid_flags);
}

auto EntityManager::update(NetworkManager& net_mgr) -> void {
  if (!net_mgr.is_connected()) return;

  m_update_counter++;

  // Always process network packets continuously
  net_mgr.update([this](const PlayerPacket &pkt) {
    m_remote_packets[pkt.player_id] = pkt;
  });

  // 1. Check PlayerController to ensure we are in gameplay, not in MainMenuMap
  auto pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PlayerController"));
  if (!pc || pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) || !IsObjectValid(pc)) {
    return;
  }

  auto pc_class_name = pc->GetClassPrivate()->GetName();
  if (pc_class_name == STR("PC_MainMenu_C")) {
    // In Main Menu: do not sync or spawn cars into the showroom
    m_remote_players.clear();
    m_ghost_car_class = nullptr;
    return;
  }

  // 2. Get local player's active world
  auto actor_pc = static_cast<RC::Unreal::AActor*>(pc);
  auto current_world = actor_pc ? actor_pc->GetWorld() : nullptr;
  if (!current_world) return;

  if (current_world != m_current_world) {
    m_current_world = current_world;
    m_remote_players.clear();
    m_ghost_car_class = nullptr;
    RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-Entity] World transitioned to new gameplay map.\n"));
  }

  // 3. Locate local player's car and send transform
  RC::Unreal::UObject* local_car_obj = nullptr;
  auto get_pawn_func = pc->GetFunctionByNameInChain(STR("K2_GetPawn"));
  if (get_pawn_func) {
    struct { RC::Unreal::UObject* ReturnValue{nullptr}; } pawn_p{};
    pc->ProcessEvent(get_pawn_func, &pawn_p);
    local_car_obj = pawn_p.ReturnValue;
  }

  if (!local_car_obj || !IsObjectValid(local_car_obj)) {
    local_car_obj = RC::Unreal::UObjectGlobals::FindFirstOf(STR("newCar_C"));
  }

  if (local_car_obj && IsObjectValid(local_car_obj) && !local_car_obj->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject)) {
    auto car_actor = static_cast<RC::Unreal::AActor*>(local_car_obj);
    auto loc = car_actor->K2_GetActorLocation();
    auto rot = car_actor->K2_GetActorRotation();

    net_mgr.send_local_transform(
        static_cast<float>(loc.GetX()), static_cast<float>(loc.GetY()),
        static_cast<float>(loc.GetZ()), static_cast<float>(rot.GetPitch()),
        static_cast<float>(rot.GetYaw()), static_cast<float>(rot.GetRoll()));
  }

  // 4. Resolve ghostCar_C Blueprint Class
  if (!m_ghost_car_class) {
    m_ghost_car_class = RC::Unreal::UObjectGlobals::StaticFindObject<RC::Unreal::UClass*>(
        nullptr, nullptr, STR("/Game/ghosts/ghostCar.ghostCar_C"));
    if (!m_ghost_car_class) {
      auto ghost_obj = RC::Unreal::UObjectGlobals::FindFirstOf(STR("ghostCar_C"));
      if (ghost_obj && !ghost_obj->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) && IsObjectValid(ghost_obj)) {
        m_ghost_car_class = ghost_obj->GetClassPrivate();
      }
    }
    if (!m_ghost_car_class) {
      try {
        RC::Unreal::FSoftObjectPath ghost_path(RC::Unreal::FString(STR("/Game/ghosts/ghostCar.ghostCar_C")));
        auto loaded = ghost_path.TryLoad();
        if (loaded) {
          m_ghost_car_class = static_cast<RC::Unreal::UClass*>(loaded);
        }
      } catch (...) {
      }
    }
    if (m_ghost_car_class) {
      RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-Entity] Resolved ghostCar_C class successfully!\n"));
    }
  }

  // 5. Spawn and update remote player ghost cars
  for (const auto &[player_id, pkt] : m_remote_packets) {
    auto it = m_remote_players.find(player_id);
    if (it == m_remote_players.end() || !IsObjectValid(it->second)) {
      if (m_ghost_car_class) {
        RC::Unreal::FVector spawn_loc{static_cast<double>(pkt.pos_x),
                                      static_cast<double>(pkt.pos_y),
                                      static_cast<double>(pkt.pos_z)};
        RC::Unreal::FRotator spawn_rot{static_cast<double>(pkt.pitch),
                                       static_cast<double>(pkt.yaw),
                                       static_cast<double>(pkt.roll)};

        auto new_remote_car =
            current_world->SpawnActor(m_ghost_car_class, &spawn_loc, &spawn_rot);
        if (new_remote_car && IsObjectValid(new_remote_car)) {
          m_remote_players[player_id] = new_remote_car;
          RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-Entity] Spawned ghost car for player %u!\n"), player_id);

          auto act_func = new_remote_car->GetFunctionByNameInChain(STR("activateGhost"));
          if (act_func) {
            new_remote_car->ProcessEvent(act_func, nullptr);
          }
        }
      }
    } else {
      auto remote_car_actor = it->second;
      RC::Unreal::FVector target_loc{static_cast<double>(pkt.pos_x),
                                     static_cast<double>(pkt.pos_y),
                                     static_cast<double>(pkt.pos_z)};
      RC::Unreal::FRotator target_rot{static_cast<double>(pkt.pitch),
                                      static_cast<double>(pkt.yaw),
                                      static_cast<double>(pkt.roll)};
      RC::Unreal::FHitResult hit{};
      remote_car_actor->K2_SetActorLocationAndRotation(target_loc, target_rot,
                                                       false, hit, true);
    }
  }
}
