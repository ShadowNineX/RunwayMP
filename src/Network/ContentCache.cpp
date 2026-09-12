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
#include <cmath>
#include <cstdlib>
#include <fstream>
#include <memory>
#include <iterator>
#include <limits>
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
    bool commit_new(const std::filesystem::path& final) {
        if (!valid() || !FlushFileBuffers(m_file)) return false;
        close();
        m_committed = MoveFileExW(m_path.c_str(), final.c_str(), MOVEFILE_WRITE_THROUGH) != FALSE;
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
constexpr uint64_t kNativeStageQuotaBytes = 1024ull * 1024 * 1024;
constexpr size_t kNativeStageQuotaFiles = 512;

bool read_regular_file(const std::filesystem::path& path, uint64_t maximum, std::vector<uint8_t>& bytes) {
    if (!path.is_absolute() || maximum == 0 || maximum > ContentCache::AbsoluteMaxBytes) return false;
    HANDLE handle = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (handle == INVALID_HANDLE_VALUE) return false;
    struct Close { HANDLE value; ~Close() { CloseHandle(value); } } close{handle};
    BY_HANDLE_FILE_INFORMATION info{};
    if (!GetFileInformationByHandle(handle, &info) || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) ||
        (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) return false;
    const uint64_t size = (static_cast<uint64_t>(info.nFileSizeHigh) << 32) | info.nFileSizeLow;
    if (size == 0 || size > maximum || size > ContentCache::AbsoluteMaxBytes || size > static_cast<uint64_t>(SIZE_MAX)) return false;
    bytes.resize(static_cast<size_t>(size));
    size_t offset{};
    while (offset < bytes.size()) {
        const DWORD wanted = static_cast<DWORD>(std::min<size_t>(bytes.size() - offset, 64 * 1024));
        DWORD read{};
        if (!ReadFile(handle, bytes.data() + offset, wanted, &read, nullptr) || read == 0) return false;
        offset += read;
    }
    return true;
}

std::string_view trim(std::string_view value) {
    while (!value.empty() && (value.front() == ' ' || value.front() == '\t')) value.remove_prefix(1);
    while (!value.empty() && (value.back() == ' ' || value.back() == '\t')) value.remove_suffix(1);
    return value;
}

bool finite_number(std::string_view text) {
    text = trim(text);
    if (text.empty() || text.size() > 96) return false;
    std::string copy(text);
    char* end{};
    const float value = std::strtof(copy.c_str(), &end);
    return end == copy.c_str() + copy.size() && std::isfinite(value);
}

bool transform_is_finite(const std::vector<std::string_view>& columns) {
    if (columns.size() < 10) return false;
    for (size_t i = 1; i < 10; ++i) if (!finite_number(columns[i])) return false;
    return true;
}

bool safe_directory(const std::filesystem::path& path) {
    if (!path.is_absolute()) return false;
    HANDLE handle = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
        OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (handle == INVALID_HANDLE_VALUE) return false;
    struct Close { HANDLE value; ~Close() { CloseHandle(value); } } close{handle};
    BY_HANDLE_FILE_INFORMATION info{};
    return GetFileInformationByHandle(handle, &info) && (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) &&
        !(info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT);
}

bool safe_regular_file_size(const std::filesystem::path& path, uint64_t& size) {
    HANDLE handle = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (handle == INVALID_HANDLE_VALUE) return false;
    struct Close { HANDLE value; ~Close() { CloseHandle(value); } } close{handle};
    BY_HANDLE_FILE_INFORMATION info{};
    if (!GetFileInformationByHandle(handle, &info) || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) ||
        (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) return false;
    size = (static_cast<uint64_t>(info.nFileSizeHigh) << 32) | info.nFileSizeLow;
    return true;
}

bool native_stage_filename(const std::wstring& filename) {
    if (filename.size() != 77 || filename.substr(0, 9) != L"runwaymp-" || filename.substr(73) != L".csv") return false;
    std::string hash;
    hash.reserve(64);
    for (size_t i = 9; i < 73; ++i) {
        if (filename[i] > 0x7f) return false;
        hash.push_back(static_cast<char>(filename[i]));
    }
    return ContentCache::valid_sha256(hash);
}

bool native_stage_quota_allows(const std::filesystem::path& directory, uint64_t incoming_bytes) {
    uint64_t total{};
    size_t files{};
    std::error_code error;
    for (const std::filesystem::directory_entry& entry : std::filesystem::directory_iterator(directory, error)) {
        if (error) return false;
        if (!native_stage_filename(entry.path().filename().wstring())) continue;
        // A RunwayMP-owned name must always be our regular file. A reparse
        // point or any other type is unsafe and must not be treated as quota.
        uint64_t bytes{};
        if (!safe_regular_file_size(entry.path(), bytes) || bytes > kNativeStageQuotaBytes || total > kNativeStageQuotaBytes - bytes) return false;
        total += bytes;
        ++files;
    }
    return files < kNativeStageQuotaFiles && incoming_bytes <= kNativeStageQuotaBytes &&
        total <= kNativeStageQuotaBytes - incoming_bytes;
}

bool stage_native_csv(const std::filesystem::path& directory, const std::string& hash, std::span<const uint8_t> content,
                      std::filesystem::path& destination) {
    if (!safe_directory(directory)) return false;
    destination = directory / ("runwaymp-" + hash + ".csv");
    std::error_code error;
    const auto status = std::filesystem::symlink_status(destination, error);
    if (!error && status.type() != std::filesystem::file_type::not_found) {
        std::vector<uint8_t> existing;
        if (!std::filesystem::is_regular_file(status) || !read_regular_file(destination, static_cast<uint64_t>(content.size()), existing) ||
            existing.size() != content.size() || !std::equal(existing.begin(), existing.end(), content.begin())) return false;
        return true;
    }
    if (error && error != std::errc::no_such_file_or_directory) return false;
    if (!native_stage_quota_allows(directory, static_cast<uint64_t>(content.size()))) return false;
    const auto temporary = directory / ("runwaymp-" + hash + "." + std::to_string(GetCurrentProcessId()) + "." + std::to_string(GetTickCount64()) + ".tmp");
    TempFile file(temporary);
    if (!file.valid() || content.size() > static_cast<size_t>(std::numeric_limits<DWORD>::max()) || !file.write(content.data(), static_cast<DWORD>(content.size()))) return false;
    return file.commit_new(destination);
}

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
        if (filename.size() != 68 || filename.substr(64) != L".csv") continue;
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

bool ContentCache::valid_level_csv(std::span<const uint8_t> data) {
    if (data.empty() || data.size() > AbsoluteMaxBytes || data.size() > static_cast<size_t>(INT_MAX) ||
        MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, reinterpret_cast<const char*>(data.data()), static_cast<int>(data.size()), nullptr, 0) <= 0) return false;
    const std::string_view text(reinterpret_cast<const char*>(data.data()), data.size());
    bool metadata{}, vectors{}, deleter{}, start{}, finish{}, placeable{};
    size_t line_start{};
    for (size_t cursor = 0; cursor <= text.size(); ++cursor) {
        if (cursor != text.size() && text[cursor] != '\n') continue;
        std::string_view line = text.substr(line_start, cursor - line_start);
        line_start = cursor + 1;
        if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
        if (line.empty()) continue;
        if (line.size() > 64 * 1024 || line.find('\0') != std::string_view::npos) return false;
        std::vector<std::string_view> columns;
        columns.reserve(32);
        size_t column_start{};
        for (size_t i = 0; i <= line.size(); ++i) {
            if (i != line.size() && line[i] != ',') continue;
            if (columns.size() == 512) return false;
            columns.push_back(trim(line.substr(column_start, i - column_start)));
            column_start = i + 1;
        }
        const auto kind = columns.empty() ? std::string_view{} : columns.front();
        if (kind.empty() || kind.size() > 96 || !std::all_of(kind.begin(), kind.end(), [](unsigned char c) { return std::isalnum(c) || c == '_'; })) return false;
        if (kind == "metadata") { metadata = columns.size() >= 3; continue; }
        if (kind == "VectorVariables") { vectors = columns.size() >= 5; continue; }
        if (kind == "deleterPoints") { deleter = columns.size() >= 3; continue; }
        if (kind == "startLine") { start = transform_is_finite(columns); continue; }
        if (kind == "finishLine") { finish = transform_is_finite(columns); continue; }
        // Every native placeable observed in the shipped level files begins
        // with an asset type and has the nine core transform fields. Later
        // columns are asset-specific and intentionally remain opaque here.
        if (!transform_is_finite(columns)) return false;
        placeable = true;
    }
    return metadata && vectors && deleter && start && finish && placeable;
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

bool ContentCache::download(uint64_t request_generation, Manifest manifest, std::filesystem::path native_directory) {
    m_generation.store(request_generation);
    Result bad{request_generation, manifest.sha256};
    if (m_root.empty()) bad.error = "The content cache has no absolute mod directory.";
    else if (!valid_https_url(manifest.download_url)) bad.error = "Approved map download URLs must use HTTPS.";
    else if (!valid_sha256(manifest.sha256)) bad.error = "Approved map content has an invalid SHA-256 hash.";
    else if (!manifest.max_bytes || manifest.max_bytes > AbsoluteMaxBytes) bad.error = "Approved map content exceeds the cache limit.";
    else if (!native_directory.empty() && !native_directory.is_absolute()) bad.error = "The native level directory must be absolute.";
    if (!bad.error.empty()) { publish(std::move(bad)); return false; }
    std::transform(manifest.sha256.begin(), manifest.sha256.end(), manifest.sha256.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    { std::lock_guard lock(m_mutex); m_pending = Request{request_generation, std::move(manifest), {}, std::move(native_directory), Request::Kind::Download}; }
    m_wake.notify_one();
    return true;
}

bool ContentCache::verify_local(uint64_t request_generation, std::filesystem::path absolute_path, Manifest manifest) {
    m_generation.store(request_generation);
    Result bad{request_generation, manifest.sha256};
    if (!absolute_path.is_absolute()) bad.error = "The native level path must be absolute.";
    else if (_wcsicmp(absolute_path.extension().c_str(), L".csv") != 0) bad.error = "The native level path must name a CSV file.";
    else if (!valid_sha256(manifest.sha256)) bad.error = "Approved map content has an invalid SHA-256 hash.";
    else if (!manifest.max_bytes || manifest.max_bytes > AbsoluteMaxBytes) bad.error = "Approved map content exceeds the cache limit.";
    if (!bad.error.empty()) { publish(std::move(bad)); return false; }
    std::transform(manifest.sha256.begin(), manifest.sha256.end(), manifest.sha256.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    { std::lock_guard lock(m_mutex); m_pending = Request{request_generation, std::move(manifest), std::move(absolute_path), {}, Request::Kind::VerifyLocal}; }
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
        if (request && current(request->generation)) publish(request->kind == Request::Kind::Download ? fetch(*request) : verify_local_file(*request));
    }
}

ContentCache::Result ContentCache::verify_local_file(const Request& request) {
    Result result{request.generation, request.manifest.sha256};
    std::vector<uint8_t> content;
    if (!read_regular_file(request.local_path, request.manifest.max_bytes, content)) {
        result.error = "The installed campaign level could not be read safely.";
        return result;
    }
    if (!current(request.generation)) return result;
    if (!valid_level_csv(content)) { result.error = "The installed campaign level is not a supported Neodash CSV map."; return result; }
    if (!hash_matches(content, request.manifest.sha256)) { result.error = "The installed campaign level did not match its approved SHA-256 hash."; return result; }
    result.path = result.native_path = request.local_path;
    return result;
}

ContentCache::Result ContentCache::fetch(const Request& request) {
    Result result{request.generation, request.manifest.sha256};
    Url url;
    if (!parse_https_url(request.manifest.download_url, url)) { result.error = "Approved map URL is invalid."; return result; }
    std::error_code ec;
    std::filesystem::create_directories(m_root, ec);
    if (ec || !std::filesystem::is_directory(m_root, ec)) { result.error = "Could not create the mod content cache."; return result; }
    const auto final = m_root / (request.manifest.sha256 + ".csv");
    if (std::filesystem::is_regular_file(final, ec)) {
        const auto cached_size = std::filesystem::file_size(final, ec);
        if (ec || cached_size == 0 || cached_size > request.manifest.max_bytes || cached_size > AbsoluteMaxBytes) { result.error = "Cached map content exceeds its approved limit."; return result; }
        std::vector<uint8_t> bytes;
        if (!read_regular_file(final, request.manifest.max_bytes, bytes)) { result.error = "Cached map content could not be read safely."; return result; }
        if (valid_level_csv(bytes) && hash_matches(bytes, request.manifest.sha256)) {
            result.path = final;
            if (!request.native_directory.empty()) {
                if (!current(request.generation)) return Result{request.generation, request.manifest.sha256};
                if (!stage_native_csv(request.native_directory, request.manifest.sha256, bytes, result.native_path)) {
                    result.error = "Could not safely stage the verified map for the native level loader.";
                    return result;
                }
            }
            return result;
        }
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
    if (!WinHttpSendRequest(operation.get(), L"Accept: text/csv\r\n", static_cast<DWORD>(-1), WINHTTP_NO_REQUEST_DATA, 0, 0, 0) || !WinHttpReceiveResponse(operation.get(), nullptr)) { result.error = "The approved map host did not respond."; return result; }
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
    if (!valid_level_csv(content) || hash.finish() != request.manifest.sha256) { result.error = "Approved map content did not match its SHA-256 hash."; return result; }
    if (!file.commit(final)) { result.error = "Could not install verified map content."; return result; }
    result.path = final;
    if (!request.native_directory.empty()) {
        if (!current(request.generation)) return Result{request.generation, request.manifest.sha256};
        if (!stage_native_csv(request.native_directory, request.manifest.sha256, content, result.native_path)) {
            result.error = "Could not safely stage the verified map for the native level loader.";
        }
    }
    return result;
}
