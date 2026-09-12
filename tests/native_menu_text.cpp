#include "Mod/UI/NativeMenuText.hpp"
#include <cstdlib>
#include <iostream>

static void require(bool condition, const char* message) {
    if (!condition) { std::cerr << message << '\n'; std::exit(1); }
}
int main() {
    using NativeMenuText::BannerLabel;
    require(BannerLabel("CREATE CUSTOM MATCH") == "CREATE CUSTOM MATCH", "action changed");
    require(BannerLabel(" \tROOM\r\nShadowNine\n 1/8 ") == "ROOM ShadowNine 1/8", "banner retained line breaks");
    require(BannerLabel("Å日本😀", 4) == "Å日本😀", "Unicode name changed");
    require(BannerLabel("😀日abcdefgh", 5) == "😀日...", "cut split a Unicode character");
    require(BannerLabel("abc", 3) == "abc", "exact limit truncated");
    require(BannerLabel("abcd", 2) == "..", "tiny limit overflowed");
    require(BannerLabel("abc", 0).empty(), "zero limit overflowed");
    require(BannerLabel("\xf0\x9f", 40).size() > 0, "malformed UTF-8 blanked label");
    const auto repaired = BannerLabel("\xf0\x9f", 40);
    require(MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, repaired.data(),
        static_cast<int>(repaired.size()), nullptr, 0) > 0, "malformed UTF-8 not repaired");
    require(BannerLabel("one\xe2\x80\xa8two\xe2\x80\xa9three") == "one two three", "Unicode line separators retained");
    std::cout << "Native menu Unicode and single-line label checks passed\n";
}
