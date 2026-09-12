#pragma once

#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/UObject.hpp>
#include <Unreal/CoreUObject/UObject/Class.hpp>
#include <Unreal/AActor.hpp>
#include <Unreal/FWeakObjectPtr.hpp>
#include <Unreal/Hooks/GlobalCallbackId.hpp>
#include <chrono>
#include <cstdint>
#include <map>
#include <string>

#include "../../Network/NetworkManager.hpp"
#include "../../Network/RemoteMotion.hpp"
#include "../../Network/RemoteContact.hpp"
#include "VehicleCollision.hpp"

class EntityManager {
public:
    struct GameStatus {
        RC::StringType level_name;
        RC::StringType status;
        uint32_t remote_visible_count{0};
        bool gameplay_ready{false};
    };

    EntityManager() = default;
    ~EntityManager();

    auto update(NetworkManager& net_mgr) -> void;
    // Separate calls let the game-thread SEH boundary attempt local restore
    // even if an invalid remote object prevents emergency actor cleanup.
    auto emergency_disable_contacts() -> void { disable_remote_contacts(); }
    auto emergency_restore_collision() -> void { m_local_collision.restore_local(); }
    // This snapshot is updated by update() on the game thread; callers must
    // consume it from that same thread.
    auto game_status() const -> const GameStatus& { return m_game_status; }
    // Consumed by MenuManager after update() on the game thread. The native
    // pause input is suppressed only for an active managed race.
    bool take_race_menu_toggle() { const bool result = m_request_race_menu; m_request_race_menu = false; return result; }

private:
    struct RemoteState {
        PlayerPacket packet{};
        RunwayMP::RemoteMotion motion;
        std::chrono::steady_clock::time_point last_received{};
        std::chrono::steady_clock::time_point next_spawn_attempt{};
        bool has_sequence{false};
        RunwayMP::RemoteContact contact;
        RunwayMP::WheelContact::Estimator wheel_contact;
        bool collision_configured{false};
        bool collision_enabled{false};
        std::chrono::steady_clock::time_point next_collision_attempt{};
        std::string display_name;
        std::chrono::steady_clock::time_point next_nameplate_update{};
        std::string attempted_appearance;
        std::string pending_appearance;
        bool appearance_applied{false};
        unsigned appearance_attempts{};
        std::chrono::steady_clock::time_point next_appearance_lookup{};
        std::chrono::steady_clock::time_point next_appearance_attempt{};
    };

    // Every object here is created by this manager and attached to the native
    // player HUD canvas.  Keep weak references so a rebuilt HUD never leaves
    // a dangling game object in our state.
    struct RemoteHudMarker {
        RC::Unreal::FWeakObjectPtr icon;
        RC::Unreal::FWeakObjectPtr name;
        std::string displayed_name;
    };

    auto clear_remote_players() -> void;
    auto disable_remote_contacts() -> void;
    auto clear_remote_actors(uint32_t player_id) -> void;
    auto remove_remote_player(uint32_t player_id) -> void;
    auto expire_stale_remote_players() -> void;
    auto clear_remote_hud_marker(uint32_t player_id) -> void;
    auto clear_remote_hud_markers() -> void;
    auto discover_player_hud() -> RC::Unreal::UObject*;
    auto local_hud_progress(RC::Unreal::UObject* current_world) -> float;
    auto update_remote_hud(NetworkManager& net_mgr) -> void;
    auto update_status(const RC::StringType& status) -> void;
    auto apply_server_rules(NetworkManager& net_mgr,
                            RC::Unreal::UObject* current_world) -> void;
    // This only runs from update() on the game thread.  Do not call it from
    // the mod unload path, because it restores live game objects.
    auto restore_server_rules(bool restore_timer_values = true) -> void;
    auto ensure_integrity_hooks() -> void;
    auto on_local_restart() -> void;
    auto set_local_input(RC::Unreal::UObject* car, RC::Unreal::UObject* controller, bool enabled) -> void;
    auto apply_managed_spawn(NetworkManager& net_mgr, RC::Unreal::UObject* world,
                             RC::Unreal::UObject* car, RC::Unreal::UObject* controller) -> void;
    // Native level travel is initiated only on the game thread and only after
    // the master-selected map has passed local catalog/content checks.
    auto request_managed_travel(NetworkManager& net_mgr,
                                RC::Unreal::UObject* current_world) -> bool;
    auto verify_native_start_anchor(NetworkManager& net_mgr,
                                    RC::Unreal::UObject* current_world) -> bool;
    bool native_loading_reset_allowed();
    bool override_level_motion(RC::Unreal::UObject* actor, const RC::StringType& function_name);

    RC::Unreal::FWeakObjectPtr m_ghost_car_class;
    RC::Unreal::FWeakObjectPtr m_ghost_manager;
    RC::Unreal::FWeakObjectPtr m_current_world;
    std::map<uint32_t, RC::Unreal::FWeakObjectPtr> m_remote_players;
    std::map<uint32_t, RemoteState> m_remote_states;
    std::map<uint32_t, RemoteHudMarker> m_remote_hud_markers;
    RC::Unreal::FWeakObjectPtr m_player_hud_widget;
    RC::Unreal::FWeakObjectPtr m_player_marker_canvas;
    uint32_t m_current_map_epoch{0};
    bool m_sync_active{false};
    std::string m_last_announced_map;
    bool m_was_connected{false};
    bool m_was_host{false};
    bool m_host_map_choice_allowed{false};
    RC::Unreal::FWeakObjectPtr m_game_mode;
    RC::Unreal::FWeakObjectPtr m_game_instance;
    RC::Unreal::FWeakObjectPtr m_player_controller;
    RC::Unreal::FWeakObjectPtr m_deleter_controller;
    RC::Unreal::FWeakObjectPtr m_timer_game_instance;
    RC::Unreal::FWeakObjectPtr m_stopwatch_widget;
    RC::Unreal::FWeakObjectPtr m_stopwatch_text;
    RC::StringType m_active_level_name;
    bool m_gameplay_ready{false};
    bool m_ghost_class_resolve_attempted{false};
    bool m_deleter_mode_captured{false};
    bool m_deleter_original_ambience{false};
    bool m_deleter_enable_pending{false};
    bool m_timer_values_captured{false};
    bool m_stopwatch_visibility_captured{false};
    bool m_deleter_disabled{false};
    bool m_timer_disabled{false};
    bool m_practice_run_tainted{false};
    uint8_t m_stopwatch_original_visibility{0};
    float m_original_player_timer{0.0f};
    float m_original_timer_elapsed{0.0f};
    RC::Unreal::Hook::GlobalCallbackId m_process_internal_hook_id{
        RC::Unreal::Hook::ERROR_ID};
    RC::Unreal::Hook::GlobalCallbackId m_process_local_script_hook_id{
        RC::Unreal::Hook::ERROR_ID};
    std::chrono::steady_clock::time_point m_last_send_time{};
    std::chrono::steady_clock::time_point m_last_appearance_capture{};
    std::chrono::steady_clock::time_point m_last_visual_update{};
    std::chrono::steady_clock::time_point m_bump_ready_after{};
    float m_bump_allowance{300.0f};
    bool m_bump_needs_rearm{true};
    bool m_discard_local_correction{false};
    NetworkManager* m_active_network{};
    bool m_managed_input_held{};
    RC::Unreal::FWeakObjectPtr m_managed_input_car;
    RC::Unreal::FWeakObjectPtr m_managed_input_controller;
    bool m_allow_managed_reset{};
    bool m_has_pending_managed_spawn{};
    RunwayProtocol::SpawnGrantPacket m_pending_managed_spawn{};
    uint32_t m_authorized_round{};
    uint32_t m_authorized_spawn_generation{};
    uint32_t m_reset_round{};
    uint32_t m_reset_spawn_generation{};
    std::string m_managed_travel_target;
    std::string m_reported_native_anchor;
    bool m_native_load_in_progress{};
    bool m_native_load_timed_out{};
    uint32_t m_native_load_epoch{};
    std::chrono::steady_clock::time_point m_native_load_deadline{};
    std::chrono::steady_clock::time_point m_next_managed_travel_attempt{};
    std::chrono::steady_clock::time_point m_next_start_anchor_check{};
    bool m_native_start_anchor_verified{};
    bool m_request_race_menu{};
    VehicleCollision::LocalSettings m_local_collision;
    uint32_t m_game_thread_id{};
    double m_shared_level_seconds{-1.0};
    std::chrono::steady_clock::time_point m_shared_level_sample{};
    uint8_t m_reported_level_motion{};
    std::chrono::steady_clock::time_point m_last_bump_log{};
    std::chrono::steady_clock::time_point m_last_wheel_contact_log{};
    std::chrono::steady_clock::time_point m_last_discovery_time{};
    std::chrono::steady_clock::time_point m_last_rule_discovery_time{};
    std::chrono::steady_clock::time_point m_last_hud_discovery_time{};
    std::chrono::steady_clock::time_point m_last_lifetime_refresh{};
    GameStatus m_game_status{};
};
