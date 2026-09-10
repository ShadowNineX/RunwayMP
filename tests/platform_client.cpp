#include "Network/PlatformClient.hpp"
#include <cstdlib>
#include <iostream>

static void require(bool condition, const char* message) {
    if (!condition) { std::cerr << message << '\n'; std::exit(1); }
}
int main() {
    using Client = PlatformClient;
    require(Client::valid_base_url("https://service.example/platform", false), "valid HTTPS base path rejected");
    for (const auto* url : {"", "http://service.example", "https://user:password@service.example", "https://service.example?token=secret", "https://service.example/#fragment", "https://service.example\r\nX-Test: value", "file:///local"})
        require(!Client::valid_base_url(url, false), "unsafe service URL accepted");
    require(!Client::valid_base_url("http://127.0.0.1:3000", false), "HTTP enabled without explicit opt-in");
    require(Client::valid_base_url("http://127.0.0.1:3000", true), "loopback development endpoint rejected");
    require(!Client::valid_base_url("http://127.0.0.1.evil.example", true), "loopback lookalike accepted");
    Client client;
    require(!client.active(), "HTTP active before Multiplayer entry");
    require(!client.request("offline", "GET", "/v1/me"), "offline request queued");
    std::string error;
    require(client.open("https://service.example", false, error), "valid configuration rejected");
    const auto first = client.generation();
    require(!client.request("bad", "GET", "//evil.example\r\n"), "header injection queued");
    require(!client.request("huge", "POST", "/v1/auth", std::string(65537, 'x')), "oversized body queued");
    client.cancel_pending();
    require(client.generation() != first && client.active(), "cancellation must invalidate completions without dropping cleanup credentials");
    client.close();
    require(!client.active() && client.take_responses().empty(), "leaving retained active requests/results");
    require(!client.open("http://service.example", false, error) && !client.active(), "bad reentry remained online");
    std::cout << "Platform client isolation and URL bounds passed\n";
}
