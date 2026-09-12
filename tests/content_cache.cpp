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

    constexpr std::string_view level =
        "metadata,difficultyMultiplier,0.8,associatedSong,None,isCampaign,1\n"
        "VectorVariables,heightFogColor,0,0.1,0.2,sunColor,1,0,0\n"
        "deleterPoints,timePoints,0,1,posPoints,1,2\n"
        "startLine,0,1,2,0,0,0,1,1,1\n"
        "finishLine,10,1,2,0,0,0,1,1,1\n"
        "multiCube,5,1,2,0,0,0,1,1,1,ScalarVariables,glowIntensity,1\n";
    const std::span<const uint8_t> csv(reinterpret_cast<const uint8_t*>(level.data()), level.size());
    require(ContentCache::valid_level_csv(csv), "valid native level CSV rejected");
    require(!ContentCache::valid_level_csv(json), "JSON accepted as a native level CSV");
    constexpr std::string_view invalid_level =
        "metadata,difficultyMultiplier,0.8\nVectorVariables,heightFogColor,0,0,0\ndeleterPoints,timePoints,0\n"
        "startLine,0,1,2,0,0,0,1,1,1\nfinishLine,nan,1,2,0,0,0,1,1,1\nmultiCube,5,1,2,0,0,0,1,1,1\n";
    require(!ContentCache::valid_level_csv(std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(invalid_level.data()), invalid_level.size())), "non-finite native transform accepted");

    const auto seed = std::to_string(std::chrono::steady_clock::now().time_since_epoch().count());
    const auto root = std::filesystem::temp_directory_path() / ("runwaymp-content-cache-test-" + seed);
    const auto cache = root / "content-cache";
    require(std::filesystem::create_directory(root), "could not create unique test root");
    require(std::filesystem::create_directory(cache), "could not create owned cache root");
    const auto oversized = cache / (std::string(hash) + ".csv");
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

    const std::string level_hash = ContentCache::sha256_hex(csv);
    const auto native_levels = root / "native-levels";
    require(std::filesystem::create_directory(native_levels), "could not create native level directory");
    const auto cached_level = cache / (level_hash + ".csv");
    { std::ofstream file(cached_level, std::ios::binary); file.write(level.data(), static_cast<std::streamsize>(level.size())); require(static_cast<bool>(file), "could not write cached level fixture"); }
    const auto staged = native_levels / ("runwaymp-" + level_hash + ".csv");
    {
        ContentCache content(root);
        require(content.download(10, {"https://maps.example.invalid/revision.csv", level_hash, static_cast<uint64_t>(level.size())}, std::filesystem::absolute(native_levels)), "native staging request rejected");
        bool received{};
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) {
                require(result.error.empty(), "verified cached level was not staged");
                require(result.path == cached_level && result.native_path == staged, "staged native path was not returned");
                std::ifstream file(staged, std::ios::binary); std::string copy((std::istreambuf_iterator<char>(file)), {});
                require(copy == level, "staged native content differed from the verified cache");
                received = true;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "native staging did not complete");
        { std::ofstream file(staged, std::ios::binary | std::ios::trunc); file << "user file"; require(static_cast<bool>(file), "could not alter owned staged fixture"); }
        require(content.download(11, {"https://maps.example.invalid/revision.csv", level_hash, static_cast<uint64_t>(level.size())}, std::filesystem::absolute(native_levels)), "mismatch staging request rejected early");
        received = false;
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) { require(!result.error.empty(), "mismatched staged map was replaced"); received = true; }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "mismatched staged map did not complete");
        require(content.download(12, {"https://maps.example.invalid/revision.csv", level_hash, static_cast<uint64_t>(level.size())}, std::filesystem::absolute(native_levels)), "canceled staging request rejected");
        content.cancel(13);
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        require(content.take_results().empty(), "canceled staging produced a stale result");
    }
    require(std::filesystem::remove(staged), "could not remove owned staged level");
    require(std::filesystem::remove(native_levels), "could not remove native level directory");

    const auto quota_levels = root / "quota-levels";
    require(std::filesystem::create_directory(quota_levels), "could not create quota level directory");
    const auto quota_staged = quota_levels / ("runwaymp-" + level_hash + ".csv");
    { std::ofstream file(quota_staged, std::ios::binary); file.write(level.data(), static_cast<std::streamsize>(level.size())); require(static_cast<bool>(file), "could not create quota staged fixture"); }
    size_t created{};
    for (unsigned int index{}; created < 511; ++index) {
        std::string owned_hash(64, 'a');
        std::snprintf(owned_hash.data() + 56, 9, "%08x", index);
        if (owned_hash == level_hash) continue;
        const auto owned = quota_levels / ("runwaymp-" + owned_hash + ".csv");
        std::ofstream file(owned, std::ios::binary); file << 'x';
        require(static_cast<bool>(file), "could not fill native staging quota");
        ++created;
    }
    {
        ContentCache content(root);
        require(content.download(14, {"https://maps.example.invalid/revision.csv", level_hash, static_cast<uint64_t>(level.size())}, std::filesystem::absolute(quota_levels)), "existing quota staging request rejected");
        bool received{};
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) { require(result.error.empty() && result.native_path == quota_staged, "matching staged map was rejected at quota"); received = true; }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "matching staged map did not complete at quota");
        std::string alternate(level); alternate.replace(alternate.find("0.8"), 3, "0.9");
        const std::span<const uint8_t> alternate_csv(reinterpret_cast<const uint8_t*>(alternate.data()), alternate.size());
        const auto alternate_hash = ContentCache::sha256_hex(alternate_csv);
        const auto alternate_cache = cache / (alternate_hash + ".csv");
        { std::ofstream file(alternate_cache, std::ios::binary); file.write(alternate.data(), static_cast<std::streamsize>(alternate.size())); require(static_cast<bool>(file), "could not write alternate cache fixture"); }
        require(content.download(15, {"https://maps.example.invalid/alternate.csv", alternate_hash, static_cast<uint64_t>(alternate.size())}, std::filesystem::absolute(quota_levels)), "quota rejection request rejected early");
        received = false;
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) { require(!result.error.empty(), "native staging quota accepted a new map"); received = true; }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "native staging quota did not complete");
        require(std::filesystem::remove(alternate_cache), "could not remove alternate cache fixture");
    }
    require(std::filesystem::remove(quota_staged), "could not remove quota staged fixture");
    for (unsigned int index{}; index < 512; ++index) {
        std::string owned_hash(64, 'a');
        std::snprintf(owned_hash.data() + 56, 9, "%08x", index);
        const auto owned = quota_levels / ("runwaymp-" + owned_hash + ".csv");
        if (std::filesystem::exists(owned)) require(std::filesystem::remove(owned), "could not remove quota fixture");
    }
    require(std::filesystem::remove(quota_levels), "could not remove quota level directory");
    require(std::filesystem::remove(cached_level), "could not remove cached level fixture");

    const auto native = root / "campaign.csv";
    { std::ofstream file(native, std::ios::binary); file.write(level.data(), static_cast<std::streamsize>(level.size())); require(static_cast<bool>(file), "could not write native level fixture"); }
    {
        ContentCache content(root);
        require(content.verify_local(10, std::filesystem::absolute(native), {"", level_hash, static_cast<uint64_t>(level.size())}), "local verification request rejected");
        bool received{};
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) {
                require(result.error.empty(), "valid native level verification failed");
                require(result.path == std::filesystem::absolute(native) && result.native_path == std::filesystem::absolute(native), "native level path was not returned");
                received = true;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "native level verification did not complete");
        require(content.verify_local(11, std::filesystem::absolute(native), {"", std::string(hash), static_cast<uint64_t>(level.size())}), "bad hash verification request rejected early");
        received = false;
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) { require(!result.error.empty(), "wrong native hash produced success"); received = true; }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "wrong native hash did not complete");
        require(content.verify_local(12, std::filesystem::absolute(native), {"", level_hash, static_cast<uint64_t>(level.size() - 1)}), "size-limited verification request rejected");
        received = false;
        for (int attempt = 0; attempt < 50 && !received; ++attempt) {
            for (const auto& result : content.take_results()) { require(!result.error.empty(), "oversized native level produced success"); received = true; }
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        require(received, "oversized native level did not complete");
        require(content.verify_local(13, std::filesystem::absolute(native), {"", level_hash, static_cast<uint64_t>(level.size())}), "stale verification request rejected");
        content.cancel(14);
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        require(content.take_results().empty(), "stale native verification was published");
    }
    require(std::filesystem::remove(native), "could not remove native level fixture");
    require(std::filesystem::remove(cache), "could not remove owned cache directory");
    require(std::filesystem::remove(root), "could not remove owned test root");
    return 0;
}
