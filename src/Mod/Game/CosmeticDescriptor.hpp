#pragma once
#include <array>
#include <charconv>
#include <cmath>
#include <string_view>

namespace VehicleVisuals
{
// Neodash's leaderboard ghost format. Validate before the native converter,
// which otherwise synchronously loads arbitrary supplied object paths.
inline bool parse_appearance(std::string_view input, std::array<std::string_view, 12>& fields)
{
    if (input.empty() || input.size() > 1024) return false;
    size_t offset = 0;
    for (size_t i = 0; i < fields.size(); ++i)
    {
        const auto separator = input.find(',', offset);
        if ((i < 11) != (separator != std::string_view::npos)) return false;
        fields[i] = input.substr(offset, separator == std::string_view::npos ? input.size() - offset : separator - offset);
        offset = separator + 1;
        if (i != 6 && i != 10 && i != 11)
        {
            float value{};
            const auto parsed = std::from_chars(fields[i].data(), fields[i].data() + fields[i].size(), value);
            if (parsed.ec != std::errc{} || parsed.ptr != fields[i].data() + fields[i].size() ||
                !std::isfinite(value) || value < 0 || value > 100) return false;
            continue;
        }
        const auto path = fields[i];
        if (i == 6 && (path.empty() || path == "None")) continue;
        if (path.size() > 256 || !(path.starts_with("/Game/vehicles/") ||
                (i == 6 && path.starts_with("/Game/cosmetics/animatedDecals/")))) return false;
        for (const char character : path)
            if (!((character >= 'a' && character <= 'z') || (character >= 'A' && character <= 'Z') ||
                  (character >= '0' && character <= '9') || character == '_' || character == '/' || character == '.')) return false;
        const auto dot = path.find('.');
        const auto slash = path.rfind('/');
        if (dot == std::string_view::npos || dot <= slash + 1 || path.find('.', dot + 1) != std::string_view::npos ||
            path.find("//") != std::string_view::npos || path.substr(dot + 1) != path.substr(slash + 1, dot - slash - 1)) return false;
    }
    return true;
}
}
