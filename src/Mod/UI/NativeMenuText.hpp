#pragma once

#include <windows.h>
#include <algorithm>
#include <string>
#include <string_view>

namespace NativeMenuText {
// Native banners have one line of text. Wrapping changes the surrounding
// ScaleBox's aspect ratio, shrinking the artwork and spilling into other rows.
// Bound Unicode characters, not UTF-8 bytes (which can split a Steam name).
inline std::string BannerLabel(std::string_view value, size_t maximum = 40)
{
    if (value.empty() || maximum == 0) return {};
    const int count = MultiByteToWideChar(CP_UTF8, 0, value.data(),
        static_cast<int>(value.size()), nullptr, 0);
    if (count <= 0) return {};
    std::wstring wide(static_cast<size_t>(count), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), wide.data(), count);
    std::wstring line;
    for (wchar_t character : wide) {
        const bool space = character <= L' ' || character == 0x7f ||
            character == 0x85 || character == 0x2028 || character == 0x2029;
        if (space) {
            if (!line.empty() && line.back() != L' ') line.push_back(L' ');
        } else line.push_back(character);
    }
    if (!line.empty() && line.back() == L' ') line.pop_back();
    size_t characters = 0;
    size_t cut = 0;
    for (size_t index = 0; index < line.size();) {
        if (characters == (maximum > 3 ? maximum - 3 : 0)) cut = index;
        const wchar_t character = line[index++];
        if (character >= 0xd800 && character <= 0xdbff && index < line.size() &&
            line[index] >= 0xdc00 && line[index] <= 0xdfff) ++index;
        ++characters;
    }
    if (characters > maximum) {
        line.resize(cut);
        line.append((std::min)(maximum, size_t{3}), L'.');
    }
    if (line.empty()) return {};
    const int bytes = WideCharToMultiByte(CP_UTF8, 0, line.data(), static_cast<int>(line.size()),
        nullptr, 0, nullptr, nullptr);
    std::string result(static_cast<size_t>(bytes), '\0');
    WideCharToMultiByte(CP_UTF8, 0, line.data(), static_cast<int>(line.size()),
        result.data(), bytes, nullptr, nullptr);
    return result;
}
} // namespace NativeMenuText
