#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
#include <winhttp.h>

#include <glaze/glaze.hpp>

#include "ContentCache.hpp"

#include <algorithm>
#include <array>
#include <cctype>
#include <chrono>
#include <fstream>
#include <memory>
#include <iterator>
#include <type_traits>
#include <utility>

namespace {
struct InternetClose { void operator()(void* value) const { if (value) WinHttpCloseHandle(value); } };
using Internet = std::unique_ptr<void, InternetClose>;
struct AlgorithmClose { void operator()(BCRYPT_ALG_HANDLE value) const { if (value) BCryptCloseAlgorithmProvider(value, 0); } };
using Algorithm = std::unique_ptr<std::remove_pointer_t<BCRYPT_ALG_HANDLE>, AlgorithmClose>;
struct HashClose { void operator()(BCRYPT_HASH_HANDLE value) const { if (value) BCryptDestroyHash(value); } };
using Hash = std::unique_ptr<std::remove_pointer_t<BCRYPT_HASH_HANDLE>, HashClose>;

std::wstring wide(const std::string& value) {
    if (value.empty() || value.size() > static_cast<size_t>(INT_MAX)) return {};
    const int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(), static_cast<int>(value.size()), nullptr, 0);
    if (count <= 0) return {};
    std::wstring result(count, L'\0');
    return MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(), static_cast<int>(value.size()), result.data(), count) == count ? result : std::wstring{};
}

struct Url {
    std::wstring storage, host, path;
    INTERNET_PORT port{};
};

bool parse_https_url(const std::string& value, Url& url) {
    if (!ContentCache::valid_https_url(value)) return false;
    url.storage = wide(value);
    URL_COMPONENTS parts{};
    parts.dwStructSize = sizeof(parts);
    parts.dwHostNameLength = parts.dwUrlPathLength = parts.dwExtraInfoLength = static_cast<DWORD>(-1);
    if (url.storage.empty() || !WinHttpCrackUrl(url.storage.c_str(), static_cast<DWORD>(url.storage.size()), 0, &parts) ||
        parts.nScheme != INTERNET_SCHEME_HTTPS || !parts.dwHostNameLength) return false;
    url.host.assign(parts.lpszHostName, parts.dwHostNameLength);
    url.path.assign(parts.lpszUrlPath, parts.dwUrlPathLength);
    if (parts.dwExtraInfoLength) url.path.append(parts.lpszExtraInfo, parts.dwExtraInfoLength);
    if (url.path.empty()) url.path = L"/";
    url.port = parts.nPort;
    return true;
}

class Sha256 {
public:
    Sha256() {
        BCRYPT_ALG_HANDLE raw{};
        if (BCryptOpenAlgorithmProvider(&raw, BCRYPT_SHA256_ALGORITHM, nullptr, 0) < 0) return;
        m_algorithm.reset(raw);
        DWORD bytes{}, object_size{};
        if (BCryptGetProperty(m_algorithm.get(), BCRYPT_OBJECT_LENGTH, reinterpret_cast<PUCHAR>(&object_size), sizeof(object_size), &bytes, 0) < 0 || !object_size) return;
        m_object.resize(object_size);
        BCRYPT_HASH_HANDLE hash{};
        if (BCryptCreateHash(m_algorithm.get(), &hash, m_object.data(), object_size, nullptr, 0, 0) >= 0) m_hash.reset(hash);
    }
    bool valid() const { return static_cast<bool>(m_hash); }
    bool add(const uint8_t* data, size_t size) {
        return valid() && size <= static_cast<size_t>(ULONG_MAX) && BCryptHashData(m_hash.get(), const_cast<PUCHAR>(data), static_cast<ULONG>(size), 0) >= 0;
    }
    std::string finish() {
        if (!valid()) return {};
        std::array<uint8_t, 32> bytes{};
        if (BCryptFinishHash(m_hash.get(), bytes.data(), static_cast<ULONG>(bytes.size()), 0) < 0) return {};
        static constexpr char hex[] = "0123456789abcdef";
        std::string result(bytes.size() * 2, '0');
        for (size_t i = 0; i < bytes.size(); ++i) { result[2 * i] = hex[bytes[i] >> 4]; result[2 * i + 1] = hex[bytes[i] & 15]; }
        return result;
    }
private:
    std::vector<uint8_t> m_object;
    Algorithm m_algorithm;
    Hash m_hash;
};

bool write_all(HANDLE file, const uint8_t* data, DWORD size) {
    while (size) {
        DWORD wrote{};
        if (!WriteFile(file, data, size, &wrote, nullptr) || wrote == 0) return false;
        data += wrote; size -= wrote;
    }
    return true;
}

class TempFile {
public:
    explicit TempFile(const std::filesystem::path& path) : m_path(path) {
        m_file = CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
        m_created = m_file != INVALID_HANDLE_VALUE;
    }
    ~TempFile() { close(); if (m_created && !m_committed && !m_path.empty()) DeleteFileW(m_path.c_str()); }
    bool valid() const { return m_file != INVALID_HANDLE_VALUE; }
    bool write(const uint8_t* data, DWORD size) { return valid() && write_all(m_file, data, size); }
    bool commit(const std::filesystem::path& final) {
        if (!valid() || !FlushFileBuffers(m_file)) return false;
        close();
        m_committed = MoveFileExW(m_path.c_str(), final.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) != FALSE;
        return m_committed;
    }
private:
    void close() { if (m_file != INVALID_HANDLE_VALUE) { CloseHandle(m_file); m_file = INVALID_HANDLE_VALUE; } }
    HANDLE m_file{INVALID_HANDLE_VALUE};
    std::filesystem::path m_path;
    bool m_created{};
    bool m_committed{};
};

constexpr uint64_t kCacheQuotaBytes = 1024ull * 1024 * 1024;
constexpr size_t kCacheQuotaFiles = 512;

bool cache_quota_allows(const std::filesystem::path& root, const std::filesystem::path& final, uint64_t incoming_bytes) {
    uint64_t total{};
    uint64_t replaced_bytes{};
    size_t files{};
    std::error_code error;
    for (const std::filesystem::directory_entry& entry : std::filesystem::directory_iterator(root, error)) {
        if (error) return false;
        const auto status = entry.symlink_status(error);
        if (error || !std::filesystem::is_regular_file(status)) continue;
        const auto filename = entry.path().filename().wstring();
        if (filename.size() != 69 || filename.substr(64) != L".json") continue;
        std::string stem;
        stem.reserve(64);
        for (size_t i = 0; i < 64; ++i) {
            if (filename[i] > 0x7f) { stem.clear(); break; }
            stem.push_back(static_cast<char>(filename[i]));
        }
        if (!ContentCache::valid_sha256(stem)) continue;
        const uint64_t bytes = entry.file_size(error);
        if (error || bytes > kCacheQuotaBytes || total > kCacheQuotaBytes - bytes) return false;
        total += bytes;
        if (entry.path() == final) replaced_bytes = bytes;
        ++files;
    }
    const bool replacing = std::filesystem::exists(final, error) && !error;
    return (replacing || files < kCacheQuotaFiles) && incoming_bytes <= kCacheQuotaBytes &&
           total >= replaced_bytes && total - replaced_bytes <= kCacheQuotaBytes - incoming_bytes;
}
} // namespace

ContentCache::ContentCache(std::filesystem::path mod_root)
    : m_root(mod_root.is_absolute() ? mod_root.lexically_normal() / "content-cache" : std::filesystem::path{}),
      m_thread([this](std::stop_token stop) { run(stop); }) {}

ContentCache::~ContentCache() {
    cancel(UINT64_MAX);
    m_thread.request_stop();
    m_wake.notify_all();
    if (m_thread.joinable()) m_thread.join();
}

bool ContentCache::valid_sha256(const std::string& value) {
    return value.size() == 64 && std::all_of(value.begin(), value.end(), [](unsigned char c) { return std::isxdigit(c) != 0; });
}

bool ContentCache::valid_https_url(const std::string& value) {
    if (value.size() > 2048 || value.find_first_of("\r\n\t#") != std::string::npos) return false;
    const auto text = wide(value);
    URL_COMPONENTS parts{};
    parts.dwStructSize = sizeof(parts);
    parts.dwHostNameLength = parts.dwUserNameLength = parts.dwPasswordLength = static_cast<DWORD>(-1);
    return !text.empty() && WinHttpCrackUrl(text.c_str(), static_cast<DWORD>(text.size()), 0, &parts) &&
           parts.nScheme == INTERNET_SCHEME_HTTPS && parts.dwHostNameLength != 0 &&
           parts.dwUserNameLength == 0 && parts.dwPasswordLength == 0;
}

bool ContentCache::plain_json(std::span<const uint8_t> data) {
    if (data.empty() || data.size() > AbsoluteMaxBytes ||
        MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, reinterpret_cast<const char*>(data.data()), static_cast<int>(data.size()), nullptr, 0) <= 0) return false;
    size_t first{}, last = data.size();
    while (first < last && std::isspace(data[first])) ++first;
    while (last > first && std::isspace(data[last - 1])) --last;
    if (!(first < last && ((data[first] == '{' && data[last - 1] == '}') || (data[first] == '[' && data[last - 1] == ']')))) return false;
    size_t depth{};
    bool quoted{}, escaped{};
    for (const uint8_t byte : data) {
        if (quoted) { if (escaped) escaped = false; else if (byte == '\\') escaped = true; else if (byte == '"') quoted = false; continue; }
        if (byte == '"') { quoted = true; continue; }
        if (byte == '{' || byte == '[') { if (++depth > 512) return false; }
        else if (byte == '}' || byte == ']') { if (depth == 0) return false; --depth; }
    }
    return !quoted && depth == 0 && !glz::validate_json(std::string_view(reinterpret_cast<const char*>(data.data()), data.size()));
}

std::string ContentCache::sha256_hex(std::span<const uint8_t> data) {
    Sha256 hash;
    return hash.add(data.data(), data.size()) ? hash.finish() : std::string{};
}

bool ContentCache::hash_matches(std::span<const uint8_t> data, const std::string& expected_sha256) {
    if (!valid_sha256(expected_sha256)) return false;
    const auto actual = sha256_hex(data);
    return actual.size() == expected_sha256.size() && std::equal(actual.begin(), actual.end(), expected_sha256.begin(), [](char a, char b) { return std::tolower(static_cast<unsigned char>(a)) == std::tolower(static_cast<unsigned char>(b)); });
}

bool ContentCache::download(uint64_t request_generation, Manifest manifest) {
    m_generation.store(request_generation);
    Result bad{request_generation, manifest.sha256};
    if (m_root.empty()) bad.error = "The content cache has no absolute mod directory.";
    else if (!valid_https_url(manifest.download_url)) bad.error = "Approved map download URLs must use HTTPS.";
    else if (!valid_sha256(manifest.sha256)) bad.error = "Approved map content has an invalid SHA-256 hash.";
    else if (!manifest.max_bytes || manifest.max_bytes > AbsoluteMaxBytes) bad.error = "Approved map content exceeds the cache limit.";
    if (!bad.error.empty()) { publish(std::move(bad)); return false; }
    std::transform(manifest.sha256.begin(), manifest.sha256.end(), manifest.sha256.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    { std::lock_guard lock(m_mutex); m_pending = Request{request_generation, std::move(manifest)}; }
    m_wake.notify_one();
    return true;
}

void ContentCache::cancel(uint64_t next_generation) {
    m_generation.store(next_generation);
    std::lock_guard lock(m_mutex);
    m_pending.reset();
    m_results.clear();
}

std::vector<ContentCache::Result> ContentCache::take_results() {
    std::lock_guard lock(m_mutex);
    return std::exchange(m_results, {});
}

bool ContentCache::current(uint64_t request_generation) const { return completion_is_current(request_generation, m_generation.load()); }

void ContentCache::publish(Result result) {
    if (!current(result.request_generation)) return;
    std::lock_guard lock(m_mutex);
    if (current(result.request_generation) && m_results.size() < 8) m_results.push_back(std::move(result));
}

void ContentCache::run(std::stop_token stop) {
    while (!stop.stop_requested()) {
        std::optional<Request> request;
        { std::unique_lock lock(m_mutex); if (!m_wake.wait(lock, stop, [this] { return m_pending.has_value(); })) return; request = std::move(m_pending); m_pending.reset(); }
        if (request && current(request->generation)) publish(fetch(*request));
    }
}

ContentCache::Result ContentCache::fetch(const Request& request) {
    Result result{request.generation, request.manifest.sha256};
    Url url;
    if (!parse_https_url(request.manifest.download_url, url)) { result.error = "Approved map URL is invalid."; return result; }
    std::error_code ec;
    std::filesystem::create_directories(m_root, ec);
    if (ec || !std::filesystem::is_directory(m_root, ec)) { result.error = "Could not create the mod content cache."; return result; }
    const auto final = m_root / (request.manifest.sha256 + ".json");
    if (std::filesystem::is_regular_file(final, ec)) {
        const auto cached_size = std::filesystem::file_size(final, ec);
        if (ec || cached_size == 0 || cached_size > request.manifest.max_bytes || cached_size > AbsoluteMaxBytes) { result.error = "Cached map content exceeds its approved limit."; return result; }
        std::ifstream cached(final, std::ios::binary);
        std::vector<uint8_t> bytes(static_cast<size_t>(cached_size));
        cached.read(reinterpret_cast<char*>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
        if (!cached || static_cast<size_t>(cached.gcount()) != bytes.size()) { result.error = "Cached map content could not be read safely."; return result; }
        if (plain_json(bytes) && hash_matches(bytes, request.manifest.sha256)) { result.path = final; return result; }
    }
    if (!cache_quota_allows(m_root, final, request.manifest.max_bytes)) { result.error = "The mod content cache is full."; return result; }
    Internet session(WinHttpOpen(L"RunwayMP/2", WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0));
    if (!session) { result.error = "Could not initialize the map download."; return result; }
    WinHttpSetTimeouts(session.get(), 3000, 3000, 4000, 4000);
    Internet connection(WinHttpConnect(session.get(), url.host.c_str(), url.port, 0));
    Internet operation(connection ? WinHttpOpenRequest(connection.get(), L"GET", url.path.c_str(), nullptr, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, WINHTTP_FLAG_SECURE) : nullptr);
    if (!operation) { result.error = "Could not connect to the approved map host."; return result; }
    DWORD redirects = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    WinHttpSetOption(operation.get(), WINHTTP_OPTION_REDIRECT_POLICY, &redirects, sizeof(redirects));
    if (!WinHttpSendRequest(operation.get(), L"Accept: application/json\r\n", static_cast<DWORD>(-1), WINHTTP_NO_REQUEST_DATA, 0, 0, 0) || !WinHttpReceiveResponse(operation.get(), nullptr)) { result.error = "The approved map host did not respond."; return result; }
    DWORD status{}, size = sizeof(status), advertised{};
    WinHttpQueryHeaders(operation.get(), WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, nullptr, &status, &size, nullptr);
    size = sizeof(advertised);
    if ((status != 200) || (WinHttpQueryHeaders(operation.get(), WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, nullptr, &advertised, &size, nullptr) && advertised > request.manifest.max_bytes)) { result.error = "The approved map download was rejected."; return result; }
    const auto temporary = m_root / (request.manifest.sha256 + "." + std::to_string(GetCurrentProcessId()) + "." + std::to_string(GetTickCount64()) + ".tmp");
    TempFile file(temporary);
    Sha256 hash;
    if (!file.valid() || !hash.valid()) { result.error = "Could not prepare the map cache file."; return result; }
    std::vector<uint8_t> content;
    std::array<uint8_t, 8192> buffer{};
    uint64_t total{};
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(90);
    while (current(request.generation) && std::chrono::steady_clock::now() < deadline) {
        DWORD received{};
        if (!WinHttpReadData(operation.get(), buffer.data(), static_cast<DWORD>(buffer.size()), &received)) { result.error = "The approved map download was interrupted."; return result; }
        if (!received) break;
        total += received;
        if (total > request.manifest.max_bytes || !file.write(buffer.data(), received) || !hash.add(buffer.data(), received)) { result.error = "The approved map download exceeded its limit."; return result; }
        content.insert(content.end(), buffer.begin(), buffer.begin() + received);
    }
    if (!current(request.generation)) return result;
    if (std::chrono::steady_clock::now() >= deadline) { result.error = "The approved map download timed out."; return result; }
    if (!plain_json(content) || hash.finish() != request.manifest.sha256) { result.error = "Approved map content did not match its SHA-256 hash."; return result; }
    if (!file.commit(final)) { result.error = "Could not install verified map content."; return result; }
    result.path = final;
    return result;
}
