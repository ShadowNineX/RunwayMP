#pragma once

#include <cstddef>
#include <cstdint>

namespace RunwayProtocol
{
constexpr uint32_t Magic = 0x504D5752; // "RWMP" in little-endian byte order.
constexpr uint8_t Version = 8;

enum class PacketType : uint8_t
{
    Welcome = 1,
    PlayerJoined = 2,
    PlayerLeft = 3,
    ClientTransform = 4,
    ServerTransform = 5,
    MapSelect = 6,
    SessionState = 7,
    SetRules = 8,
    SetName = 9,
    PlayerName = 10,
    SetAppearance = 11,
    PlayerAppearance = 12,
    CarBump = 13,
    LevelClock = 14,
    Authenticate = 15,
    MatchState = 16,
    SpawnGrant = 17,
    PlayerLifecycle = 18,
    Ready = 19,
    Retry = 20,
    Finish = 21,
    Death = 22,
    TimePing = 23,
    TimePong = 24,
};

enum RuleFlags : uint8_t
{
    DeleterEnabled = 1 << 0,
    TimerEnabled = 1 << 1,
    CarBumpsEnabled = 1 << 2,
};

constexpr uint8_t DefaultRules = DeleterEnabled | TimerEnabled;
constexpr uint8_t ValidRulesMask = DefaultRules | CarBumpsEnabled;

#pragma pack(push, 1)
struct PacketHeader
{
    uint32_t magic{Magic};
    uint8_t version{Version};
    PacketType type{};
    uint16_t size{};
};

struct WelcomePacket
{
    PacketHeader header{Magic, Version, PacketType::Welcome, 16};
    uint32_t player_id{};
    uint32_t player_count{};
};

struct PlayerEventPacket
{
    PacketHeader header{};
    uint32_t player_id{};
    uint32_t player_count{};
};

struct VehicleAnimation
{
    float wheel_z[5]{};
    float wheel_spin[4]{};
    float wheel_hover[4]{};
    float wheel_steer{};
    float drift_lift{};
    float drift_bounce{};
    float body_roll{};
    float body_pitch{};
    uint32_t flags{};
};

struct ClientTransformPacket
{
    PacketHeader header{Magic, Version, PacketType::ClientTransform, 140};
    uint32_t sequence{};
    uint32_t map_epoch{};
    int32_t origin_x{}, origin_y{}, origin_z{};
    float pos_x{}, pos_y{}, pos_z{};
    float pitch{}, yaw{}, roll{};
    float progress{-1.0f};
    struct VehicleAnimation animation{};
    uint32_t round_id{};
    uint32_t spawn_generation{};
};

struct PlayerPacket
{
    PacketHeader header{Magic, Version, PacketType::ServerTransform, 144};
    uint32_t player_id{};
    uint32_t sequence{};
    uint32_t map_epoch{};
    int32_t origin_x{}, origin_y{}, origin_z{};
    float pos_x{}, pos_y{}, pos_z{};
    float pitch{}, yaw{}, roll{};
    float progress{-1.0f};
    struct VehicleAnimation animation{};
    uint32_t round_id{};
    uint32_t spawn_generation{};
};

struct AuthenticatePacket { PacketHeader header{Magic, Version, PacketType::Authenticate, 520}; uint16_t token_len{}; uint16_t reserved{}; char token[508]{}; };
struct MatchStatePacket { PacketHeader header{Magic, Version, PacketType::MatchState, 112}; uint8_t phase{}; uint8_t mode{}; uint8_t map_id_len{}; uint8_t reserved{}; uint32_t round_id{}; uint32_t map_epoch{}; uint32_t reserved2{}; uint64_t deadline_ms{}; char map_id[64]{}; uint64_t race_start_ms{}; uint8_t padding[8]{}; };
struct TimeSyncPacket { PacketHeader header{}; uint64_t client_ms{}; uint64_t server_ms{}; };
struct SpawnGrantPacket { PacketHeader header{Magic, Version, PacketType::SpawnGrant, 64}; uint32_t player_id{}; uint32_t round_id{}; uint32_t spawn_generation{}; uint32_t map_epoch{}; int32_t origin_x{}, origin_y{}, origin_z{}; float pos_x{}, pos_y{}, pos_z{}; float pitch{}, yaw{}, roll{}; uint8_t reserved[4]{}; };
struct PlayerLifecyclePacket { PacketHeader header{Magic, Version, PacketType::PlayerLifecycle, 24}; uint32_t player_id{}; uint32_t round_id{}; uint32_t spawn_generation{}; uint8_t event{}; uint8_t reserved[3]{}; };
struct MatchActionPacket { PacketHeader header{}; uint32_t round_id{}; uint32_t spawn_generation{}; uint32_t reserved{}; };

struct MapSelectPacket
{
    PacketHeader header{Magic, Version, PacketType::MapSelect, 76};
    uint8_t map_id_len{};
    uint8_t reserved[3]{};
    char map_id[64]{};
};

struct SessionStatePacket
{
    PacketHeader header{Magic, Version, PacketType::SessionState, 88};
    uint32_t host_id{};
    uint32_t player_count{};
    uint32_t map_epoch{};
    uint8_t map_id_len{};
    uint8_t rules{};
    uint8_t reserved[2]{};
    char map_id[64]{};
};

struct SetRulesPacket
{
    PacketHeader header{Magic, Version, PacketType::SetRules, 12};
    uint8_t rules{};
    uint8_t reserved[3]{};
};

struct SetNamePacket
{
    PacketHeader header{Magic, Version, PacketType::SetName, 44};
    uint8_t name_len{};
    uint8_t reserved[3]{};
    char name[32]{};
};

struct PlayerNamePacket
{
    PacketHeader header{Magic, Version, PacketType::PlayerName, 48};
    uint32_t player_id{};
    uint8_t name_len{};
    uint8_t reserved[3]{};
    char name[32]{};
};

struct SetAppearancePacket
{
    PacketHeader header{Magic, Version, PacketType::SetAppearance, 1036};
    uint16_t appearance_len{};
    uint16_t reserved{};
    char appearance[1024]{};
};

struct PlayerAppearancePacket
{
    PacketHeader header{Magic, Version, PacketType::PlayerAppearance, 1040};
    uint32_t player_id{};
    uint16_t appearance_len{};
    uint16_t reserved{};
    char appearance[1024]{};
};

// Server-issued only. Clients never submit collision or impulse data.
struct CarBumpPacket
{
    PacketHeader header{Magic, Version, PacketType::CarBump, 36};
    uint32_t map_epoch{};
    uint32_t event_sequence{};
    uint64_t issued_ms{};
    float delta_velocity[3]{};
};

struct LevelClockPacket
{
    PacketHeader header{Magic, Version, PacketType::LevelClock, 24};
    uint32_t map_epoch{};
    uint32_t event_sequence{};
    uint64_t elapsed_ms{};
};
#pragma pack(pop)

static_assert(sizeof(PacketHeader) == 8);
static_assert(sizeof(WelcomePacket) == 16);
static_assert(sizeof(PlayerEventPacket) == 16);
static_assert(sizeof(VehicleAnimation) == 76);
static_assert(sizeof(ClientTransformPacket) == 140);
static_assert(sizeof(PlayerPacket) == 144);
static_assert(sizeof(AuthenticatePacket) == 520);
static_assert(sizeof(MatchStatePacket) == 112);
static_assert(sizeof(SpawnGrantPacket) == 64);
static_assert(sizeof(PlayerLifecyclePacket) == 24);
static_assert(sizeof(MatchActionPacket) == 20);
static_assert(sizeof(TimeSyncPacket) == 24);
static_assert(sizeof(MapSelectPacket) == 76);
static_assert(sizeof(SessionStatePacket) == 88);
static_assert(sizeof(SetRulesPacket) == 12);
static_assert(sizeof(SetNamePacket) == 44);
static_assert(sizeof(PlayerNamePacket) == 48);
static_assert(sizeof(SetAppearancePacket) == 1036);
static_assert(sizeof(PlayerAppearancePacket) == 1040);
static_assert(sizeof(CarBumpPacket) == 36);
static_assert(sizeof(LevelClockPacket) == 24);

inline bool has_valid_header(const void *data, size_t data_size, PacketType expected_type, size_t expected_size)
{
    if (!data || data_size != expected_size || expected_size > UINT16_MAX)
        return false;

    const auto &header = *static_cast<const PacketHeader *>(data);
    return header.magic == Magic && header.version == Version &&
           header.type == expected_type && header.size == expected_size;
}
} // namespace RunwayProtocol

using RunwayProtocol::PlayerPacket;
