#pragma once
#include <cstdint>
#include <string_view>

namespace RunwayMP {
// Wire names are bounded UTF-8 text, never formatting or markup. Keep this
// compatible with the server's validation; empty means use its assigned name.
inline bool valid_player_name(std::string_view name, bool allow_empty = false) {
    if (name.empty()) return allow_empty;
    if (name.size() > 32) return false;
    bool has_visible_character = false;
    for (size_t i = 0; i < name.size();) {
        const auto first = static_cast<uint8_t>(name[i++]);
        uint32_t code = first;
        unsigned extra = 0;
        uint32_t minimum = 0;
        if (first >= 0xc2 && first <= 0xdf) { code = first & 0x1f; extra = 1; minimum = 0x80; }
        else if (first >= 0xe0 && first <= 0xef) { code = first & 0x0f; extra = 2; minimum = 0x800; }
        else if (first >= 0xf0 && first <= 0xf4) { code = first & 7; extra = 3; minimum = 0x10000; }
        else if (first >= 0x80) return false;
        for (unsigned j = 0; j < extra; ++j) {
            if (i == name.size()) return false;
            const auto next = static_cast<uint8_t>(name[i++]);
            if ((next & 0xc0) != 0x80) return false;
            code = (code << 6) | (next & 0x3f);
        }
        if (code < minimum || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff) || code < 32 || code == 127)
            return false;
        if (code != ' ' && code != 0x85 && code != 0xa0 && code != 0x1680 &&
            !(code >= 0x2000 && code <= 0x200a) && code != 0x2028 && code != 0x2029 &&
            code != 0x202f && code != 0x205f && code != 0x3000)
            has_visible_character = true;
    }
    return has_visible_character;
}
}
