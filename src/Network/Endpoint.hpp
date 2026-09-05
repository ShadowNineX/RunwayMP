#pragma once
#include <charconv>
#include <string>
#include <string_view>

namespace RunwayMP {
// Numeric addresses keep blocking DNS resolution off the game thread.
inline bool validate_endpoint(std::string_view address, int port, std::string& error) {
    if (port < 1 || port > 65535) {
        error = "Port must be between 1 and 65535.";
        return false;
    }
    if (address == "localhost") { error.clear(); return true; }
    for (int part = 0; part < 4; ++part) {
        const auto dot = address.find('.');
        const auto segment = address.substr(0, dot);
        unsigned value = 0;
        auto result = std::from_chars(segment.data(), segment.data() + segment.size(), value);
        if (segment.empty() || segment.size() > 3 || result.ec != std::errc{} ||
            result.ptr != segment.data() + segment.size() || value > 255 ||
            (part < 3 ? dot == std::string_view::npos : dot != std::string_view::npos)) {
            error = "Enter an IPv4 address (for example 192.168.1.20), or localhost.";
            return false;
        }
        if (dot != std::string_view::npos) address.remove_prefix(dot + 1);
    }
    error.clear();
    return true;
}
}
