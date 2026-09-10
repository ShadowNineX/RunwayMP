#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winhttp.h>
#include "PlatformClient.hpp"

#include <array>
#include <memory>
#include <utility>

namespace {
std::wstring wide(const std::string& value) {
    if (value.empty()) return {};
    const int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(), static_cast<int>(value.size()), nullptr, 0);
    if (count <= 0) return {};
    std::wstring result(count, L'\0');
    MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(), static_cast<int>(value.size()), result.data(), count);
    return result;
}
struct InternetClose { void operator()(void* value) const { if (value) WinHttpCloseHandle(value); } };
using Internet = std::unique_ptr<void, InternetClose>;
bool split_url(const std::string& url, URL_COMPONENTS& parts, std::wstring& storage) {
    storage = wide(url);
    parts = {};
    parts.dwStructSize = sizeof(parts);
    parts.dwHostNameLength = parts.dwUrlPathLength = parts.dwUserNameLength = parts.dwPasswordLength = parts.dwExtraInfoLength = static_cast<DWORD>(-1);
    return !storage.empty() && WinHttpCrackUrl(storage.c_str(), static_cast<DWORD>(storage.size()), 0, &parts);
}
}

PlatformClient::PlatformClient() : m_thread([this](std::stop_token stop) { run(stop); }) {}
PlatformClient::~PlatformClient() {
    close();
    m_thread.request_stop();
    m_wake.notify_all();
    // Join before the mutex/queues are destroyed. HTTP operations have bounded timeouts.
    if (m_thread.joinable()) m_thread.join();
}
bool PlatformClient::valid_base_url(const std::string& url, bool allow_loopback_http) {
    if (url.size() > 2048 || url.find_first_of("\r\n\t") != std::string::npos) return false;
    URL_COMPONENTS parts{}; std::wstring storage;
    if (!split_url(url, parts, storage) || parts.dwUserNameLength || parts.dwPasswordLength || parts.dwExtraInfoLength || !parts.dwHostNameLength) return false;
    const std::wstring host(parts.lpszHostName, parts.dwHostNameLength);
    return parts.nScheme == INTERNET_SCHEME_HTTPS ||
        (allow_loopback_http && parts.nScheme == INTERNET_SCHEME_HTTP && (host == L"127.0.0.1" || host == L"localhost" || host == L"[::1]"));
}
bool PlatformClient::open(std::string url, bool allow_loopback_http, std::string& error) {
    close();
    if (!valid_base_url(url, allow_loopback_http)) {
        error = "The multiplayer service address is missing or invalid. HTTPS is required.";
        return false;
    }
    while (url.ends_with('/')) url.pop_back();
    std::lock_guard lock(m_mutex);
    m_base_url = std::move(url);
    m_active = true;
    return true;
}
void PlatformClient::close() {
    m_active = false;
    ++m_generation;
    std::lock_guard lock(m_mutex);
    m_requests.clear();
    m_responses.clear();
    m_token.clear();
    m_base_url.clear();
}
void PlatformClient::cancel_pending() {
    std::lock_guard lock(m_mutex);
    ++m_generation;
    m_requests.clear();
    m_responses.clear();
}
void PlatformClient::set_token(std::string token) {
    std::lock_guard lock(m_mutex);
    m_token.clear();
    if (token.size() > 4096) return;
    for (unsigned char c : token) if (c <= 32 || c >= 127) return;
    m_token = std::move(token);
}
bool PlatformClient::request(std::string tag, std::string method, std::string path, std::string body) {
    if (!active() || path.empty() || path.front() != '/' || path.find_first_of("\r\n") != std::string::npos || body.size() > 65536) return false;
    std::lock_guard lock(m_mutex);
    if (!active() || m_requests.size() >= 16) return false;
    for (const auto& request : m_requests) if (request.tag == tag) return false;
    m_requests.push_back({generation(), m_base_url, m_token, std::move(tag), std::move(method), std::move(path), std::move(body)});
    m_wake.notify_one();
    return true;
}
std::vector<PlatformClient::Response> PlatformClient::take_responses() {
    std::lock_guard lock(m_mutex);
    return std::exchange(m_responses, {});
}
void PlatformClient::run(std::stop_token stop) {
    while (!stop.stop_requested()) {
        Request request;
        {
            std::unique_lock lock(m_mutex);
            if (!m_wake.wait(lock, stop, [this] { return !m_requests.empty(); })) return;
            request = std::move(m_requests.front());
            m_requests.pop_front();
        }
        if (!active() || request.generation != generation()) continue;
        auto response = perform(request);
        std::lock_guard lock(m_mutex);
        if (active() && response.generation == generation() && m_responses.size() < 32)
            m_responses.push_back(std::move(response));
    }
}
PlatformClient::Response PlatformClient::perform(const Request& request) {
    Response response{request.generation, request.tag};
    URL_COMPONENTS parts{}; std::wstring storage;
    if (!split_url(request.base_url + request.path, parts, storage)) { response.error = "Invalid service URL."; return response; }
    Internet session(WinHttpOpen(L"RunwayMP/2", WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0));
    if (!session) { response.error = "Could not initialize the service connection."; return response; }
    WinHttpSetTimeouts(session.get(), 3000, 3000, 3000, 3000);
    const std::wstring host(parts.lpszHostName, parts.dwHostNameLength);
    Internet connection(WinHttpConnect(session.get(), host.c_str(), parts.nPort, 0));
    if (!connection) { response.error = "Could not open the service connection."; return response; }
    const std::wstring path(parts.lpszUrlPath, parts.dwUrlPathLength);
    const auto method = wide(request.method);
    Internet operation(WinHttpOpenRequest(connection.get(), method.c_str(), path.c_str(), nullptr, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES,
        parts.nScheme == INTERNET_SCHEME_HTTPS ? WINHTTP_FLAG_SECURE : 0));
    if (!connection || !operation) { response.error = "Could not open the service connection."; return response; }
    if (request.tag == "auth") WinHttpSetTimeouts(operation.get(), 3000, 3000, 3000, 15000);
    DWORD redirects = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    WinHttpSetOption(operation.get(), WINHTTP_OPTION_REDIRECT_POLICY, &redirects, sizeof(redirects));
    std::wstring headers = L"Content-Type: application/json\r\nAccept: application/json\r\n";
    if (!request.token.empty()) headers += L"Authorization: Bearer " + wide(request.token) + L"\r\n";
    if (!WinHttpSendRequest(operation.get(), headers.c_str(), static_cast<DWORD>(headers.size()),
            request.body.empty() ? WINHTTP_NO_REQUEST_DATA : const_cast<char*>(request.body.data()), static_cast<DWORD>(request.body.size()), static_cast<DWORD>(request.body.size()), 0) ||
        !WinHttpReceiveResponse(operation.get(), nullptr)) {
        response.error = "The multiplayer service could not be reached. Try again.";
        return response;
    }
    DWORD status{}, length = sizeof(status);
    WinHttpQueryHeaders(operation.get(), WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, nullptr, &status, &length, nullptr);
    response.status = status;
    std::array<char, 8192> buffer{};
    const auto deadline = GetTickCount64() + 10000;
    while (active() && request.generation == generation() && GetTickCount64() < deadline) {
        DWORD count{};
        if (!WinHttpReadData(operation.get(), buffer.data(), static_cast<DWORD>(buffer.size()), &count)) { response.error = "The service response was interrupted."; break; }
        if (!count) return response;
        if (response.body.size() + count > 1024 * 1024) { response.error = "The service response exceeded its size limit."; break; }
        response.body.append(buffer.data(), count);
    }
    if (response.error.empty()) response.error = "The service request was cancelled or timed out.";
    response.body.clear();
    return response;
}
