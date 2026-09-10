#pragma once

#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

// HTTP never touches Unreal. Results retain the mode generation that issued
// them so leaving multiplayer invalidates every in-flight completion.
class PlatformClient {
public:
    struct Response {
        uint64_t generation{};
        std::string tag;
        unsigned status{};
        std::string body;
        std::string error;
    };
    PlatformClient();
    ~PlatformClient();
    bool open(std::string base_url, bool allow_loopback_http, std::string& error);
    void close();
    void cancel_pending();
    void set_token(std::string token);
    bool request(std::string tag, std::string method, std::string path, std::string body = {});
    std::vector<Response> take_responses();
    bool active() const { return m_active.load(); }
    uint64_t generation() const { return m_generation.load(); }
    static bool valid_base_url(const std::string& url, bool allow_loopback_http);
private:
    struct Request {
        uint64_t generation{};
        std::string base_url, token, tag, method, path, body;
    };
    void run(std::stop_token stop);
    Response perform(const Request& request);
    std::mutex m_mutex;
    std::condition_variable_any m_wake;
    std::deque<Request> m_requests;
    std::vector<Response> m_responses;
    std::string m_base_url, m_token;
    std::atomic_uint64_t m_generation{0};
    std::atomic_bool m_active{false};
    std::jthread m_thread;
};
