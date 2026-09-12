local hooks = {}
local instance = {serverAdress = "http://vps-ff680265.vps.ovh.net:8081/"}
function instance:IsValid() return true end
function RegisterHook(path, callback)
    hooks[path] = callback
    return 1, 2
end
function FindFirstOf(name)
    assert(name == "onlineManager_C")
    return instance
end
function ExecuteInGameThread(callback) callback() end
local tick
function LoopInGameThreadWithDelay(delay, callback)
    assert(delay == 1000)
    tick = callback
    return 3
end

dofile("tools/custom-server/Scripts/main.lua")
local endpoint = "https://neodash-api.qubiplex.com/"
assert(instance.serverAdress == endpoint, "must configure an already-existing actor")
for _, name in ipairs({"CreateHttpRequestPOST", "CreateHttpRequestGET"}) do
    local hook = assert(hooks["/Script/WebCommunication.WebCommunicationBPLibrary:" .. name])
    local function request(value)
        local parameter = {}
        function parameter:get() return {ToString = function() return value end} end
        function parameter:set(replacement) value = replacement end
        hook({}, {}, parameter)
        return value
    end
    assert(request("http://vps-ff680265.vps.ovh.net:8081/auth?ver=102a") == endpoint .. "auth?ver=102a")
    assert(request(endpoint .. "levels") == endpoint .. "levels", "already redirected request changed")
    assert(request("https://elsewhere.example/levels") == "https://elsewhere.example/levels")
    assert(request("http://vps-ff680265.vps.ovh.net:8081.evil.example/auth") ==
        "http://vps-ff680265.vps.ovh.net:8081.evil.example/auth")
end
instance = nil
tick()
instance = {serverAdress = "old", IsValid = function() return true end}
tick()
assert(instance.serverAdress == endpoint, "new actor after streaming must also be configured")
print("CustomServer existing-instance and request routing tests passed")
