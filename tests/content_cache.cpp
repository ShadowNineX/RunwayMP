#include "Network/ContentCache.hpp"

#include <array>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>
#include <string_view>
#include <thread>

namespace {
void require(bool value, const char* message) {
    if (!value) { std::fputs(message, stderr); std::fputc('\n', stderr); std::exit(1); }
}
}

int main() {
    constexpr std::string_view hash = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
    const std::array<uint8_t, 2> json{'{', '}'};
    require(ContentCache::valid_sha256(std::string(hash)), "valid SHA-256 rejected");
    require(!ContentCache::valid_sha256("../015abd7f5cc57a2dd94b7590f04ad808a08ca83d20cee6e0b792f16c6b3f3b45"), "path-like hash accepted");
    require(ContentCache::valid_https_url("https://maps.example.invalid/revision.json?signature=ok"), "HTTPS URL rejected");
    require(!ContentCache::valid_https_url("http://maps.example.invalid/map.json"), "HTTP URL accepted");
    require(!ContentCache::valid_https_url("https://maps.example.invalid/map.json#fragment"), "fragment URL accepted");
    require(ContentCache::plain_json(json), "JSON rejected");
    require(!ContentCache::plain_json(std::array<uint8_t, 2>{'M', 'Z'}), "non-JSON accepted");
    require(!ContentCache::plain_json(std::array<uint8_t, 9>{'{', 'n', 'o', 't', 'j', 's', 'o', 'n', '}'}), "malformed JSON accepted");
    require(ContentCache::hash_matches(json, std::string(hash)), "matching hash rejected");
    require(!ContentCache::hash_matches(json, "015abd7f5cc57a2dd94b7590f04ad808a08ca83d20cee6e0b792f16c6b3f3b45"), "wrong hash accepted");
    require(!ContentCache::completion_is_current(7, 8), "stale generation accepted");
    require(ContentCache::completion_is_current(7, 7), "current generation rejected");

    const auto seed = std::to_string(std::chrono::steady_clock::now().time_since_epoch().count());
    const auto root = std::filesystem::temp_directory_path() / ("runwaymp-content-cache-test-" + seed);
    const auto cache = root / "content-cache";
    require(std::filesystem::create_directory(root), "could not create unique test root");
    require(std::filesystem::create_directory(cache), "could not create owned cache root");
    const auto oversized = cache / (std::string(hash) + ".json");
    { std::ofstream large(oversized, std::ios::binary); large.seekp(static_cast<std::streamoff>(ContentCache::DefaultMaxBytes)); large.put('x'); require(static_cast<bool>(large), "could not create sparse oversized cache file"); }
    {
        ContentCache content(root);
        require(content.download(9, {"https://maps.example.invalid/revision.json", std::string(hash), ContentCache::DefaultMaxBytes}), "cache request rejected");
        bool received{};
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) {
                require(result.request_generation == 9, "wrong result generation");
                require(!result.error.empty(), "oversized cache produced success");
                received = true;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "oversized cache file did not complete");
    }
    require(std::filesystem::remove(oversized), "could not remove owned test file");
    require(std::filesystem::remove(cache), "could not remove owned cache directory");
    require(std::filesystem::remove(root), "could not remove owned test root");
    return 0;
}
