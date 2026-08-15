#pragma once

#include <cstdint>

#pragma pack(push, 1)
struct PlayerPacket
{
    uint32_t player_id;
    float pos_x, pos_y, pos_z;
    float pitch, yaw, roll;
};
#pragma pack(pop)
