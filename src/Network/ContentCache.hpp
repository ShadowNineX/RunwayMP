#pragma once

#include <atomic>
#include <cstdint>
#include <condition_variable>
#include <filesystem>
#include <mutex>
#include <optional>
#include <span>
#include <string>
#include <thread>
#include <vector>

// Downloads catalog-approved native level CSV files into <mod root>/content-cache.
// A verified file is not proof that the native game has loaded it; callers must
// keep native map integration behind its own compatibility gate.
class ContentCache {
public:
    static constexpr uint64_t DefaultMaxBytes = 64ull * 1024 * 1024;
    static constexpr uint64_t AbsoluteMaxBytes = 128ull * 1024 * 1024;

    struct Manifest {
        std::string download_url;
        std::string sha256;
        uint64_t max_bytes{DefaultMaxBytes};
    };
    struct Result {
        uint64_t request_generation{};
        std::string sha256;
        std::filesystem::path path;
        // Set for a verified installed campaign level. This is deliberately an
        // absolute path supplied by the trusted native-level resolver.
        std::filesystem::path native_path;
        std::string error;
    };

    // mod_root must be an absolute RunwayMP directory. The cache never uses a
    // map id, revision, or URL path as a filesystem name.
    explicit ContentCache(std::filesystem::path mod_root);
    ~ContentCache();
    ContentCache(const ContentCache&) = delete;
    ContentCache& operator=(const ContentCache&) = delete;

    // When native_directory is supplied, the verified cache file is also
    // staged there under a fixed content-hash filename for the native loader.
    bool download(uint64_t request_generation, Manifest manifest, std::filesystem::path native_directory = {});
    // Verifies an already-installed native level on the cache worker. The
    // caller owns map-id-to-filename resolution; this API never derives paths.
    bool verify_local(uint64_t request_generation, std::filesystem::path absolute_path, Manifest manifest);
    void cancel(uint64_t next_generation);
    std::vector<Result> take_results();

    static bool valid_sha256(const std::string& value);
    static bool valid_https_url(const std::string& value);
    static bool plain_json(std::span<const uint8_t> data);
    static bool valid_level_csv(std::span<const uint8_t> data);
    static std::string sha256_hex(std::span<const uint8_t> data);
    static bool hash_matches(std::span<const uint8_t> data, const std::string& expected_sha256);
    static bool completion_is_current(uint64_t request_generation, uint64_t current_generation) {
        return request_generation == current_generation;
    }

private:
    struct Request {
        enum class Kind { Download, VerifyLocal };
        uint64_t generation{};
        Manifest manifest;
        std::filesystem::path local_path;
        std::filesystem::path native_directory;
        Kind kind{Kind::Download};
    };
    void run(std::stop_token stop);
    Result fetch(const Request& request);
    Result verify_local_file(const Request& request);
    void publish(Result result);
    bool current(uint64_t request_generation) const;

    const std::filesystem::path m_root;
    std::atomic_uint64_t m_generation{0};
    std::mutex m_mutex;
    std::optional<Request> m_pending;
    std::vector<Result> m_results;
    std::condition_variable_any m_wake;
    std::jthread m_thread;
};
