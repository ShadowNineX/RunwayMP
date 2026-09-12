#pragma once

#include <cstdint>
#include <string>
#include <vector>

// Game-thread-only UMG shell.  It owns no transport state; MenuManager turns
// actions into master-service requests and publishes a fresh View every tick.
class NativeMenu {
public:
    enum class Screen : uint8_t { Browser, Lobby, Racing, Results };
    enum class Rules : uint8_t { Retry, OneLife };
    enum class ActionKind : uint8_t {
        OpenMultiplayer, CloseMultiplayer, Refresh, QuickPlay, CancelQueue,
        CreateRoom, JoinRoom, JoinCode, CreateParty, JoinParty, LeaveParty, LeaveRoom,
        LeaveMatch, Retry, SetReady, StartMatch, SelectMap, RandomMap, SuggestMap, VoteMap, SetMode,
        PreviousPage, NextPage, TogglePrivacy, SetPartyReady, ToggleRaceMenu,
    };

    struct Room {
        std::string id;
        std::string name;
        std::string map;
        std::string mode;
        std::string phase;
        uint32_t players{};
        uint32_t max_players{};
        uint32_t ping{};
    };
    struct Map { std::string id; std::string name; };
    struct Party {
        bool active{};
        bool leader{};
        bool ready{};
        std::string code;
        uint32_t members{};
        uint32_t max_members{4};
    };
    struct Lobby {
        bool active{};
        bool owner{};
        bool ready{};
        bool can_start{};
        bool private_room{};
        bool editable{};
        std::string id;
        std::string name;
        std::string map_id;
        Rules rules{Rules::Retry};
        uint32_t players{};
        uint32_t max_players{8};
    };
    struct View {
        bool open{};
        bool queued{};
        bool race_menu_open{};
        Screen screen{Screen::Browser};
        bool refresh_available{};
        bool quick_play_available{};
        bool create_room_available{};
        bool join_code_available{};
        bool party_available{};
        bool actions_available{};
        std::string join_code;
        std::string status;
        std::string error;
        std::string name;
        std::vector<Room> rooms;
        std::vector<Map> maps;
        Party party;
        Lobby lobby;
    };
    struct Action {
        ActionKind kind{};
        std::string value;
        Rules rules{Rules::Retry};
    };

    NativeMenu();
    ~NativeMenu();
    NativeMenu(const NativeMenu&) = delete;
    NativeMenu& operator=(const NativeMenu&) = delete;

    void update(const View& view);
    [[nodiscard]] std::vector<Action> take_actions();
    // Game-thread bridge for the native pause/back hook.  It only requests a
    // state transition; MenuManager owns whether the view actually opens.
    void request_toggle_race_menu();
    void close();
    // Explicitly called from the engine tick during mod teardown.  The
    // destructor deliberately does not call Unreal after that tick is gone.
    void shutdown();

private:
    struct Button;
    void ensure_click_hook();
    void discover_main_menu();
    void inject_main_button();
    void render_view();
    void clear_screen_buttons();
    void press(Button& button);
    void queue(ActionKind kind, std::string value = {}, Rules rules = Rules::Retry);
    void set_native_menu_hidden(bool hidden);
    void restore_input();
    void restore_main_layout();
    void update_join_code();
    void update_dynamic_text();
    bool is_owned_widget(void* object) const;

    View m_view;
    std::vector<Action> m_actions;
    std::vector<Button> m_buttons;
    uint64_t m_tick{};
    bool m_was_open{};
    bool m_screen_dirty{true};
    std::string m_join_code;
    std::string m_last_status;
    uint64_t m_click_hook{};
    // Screen-local page, never a server-list offset.  Each page is rendered
    // from the complete bounded descriptor list, so maps and rooms cannot be
    // made unreachable by viewport row limits.
    uint32_t m_page{};
    struct Handles;
    Handles* m_handles{};
};
