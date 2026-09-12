-- Compatibility repair for the user's existing CustomServer mod.
-- Preserve its configured endpoint and the game's request paths.
local endpoint = "https://neodash-api.qubiplex.com/"
local original = "http://vps-ff680265.vps.ovh.net:8081/"
local hooks = {}
local reportedRequest = false
local reportedInstance = false

local function asString(value)
    if type(value) == "string" then return value end
    if value then return value:ToString() end
    return nil
end

local function redirect(_, _, url)
    local current = asString(url:get())
    -- Never redirect another service, nor discard the API path/query string.
    if current and current:sub(1, #original) == original then
        url:set(endpoint .. current:sub(#original + 1))
        if not reportedRequest then
            reportedRequest = true
            print("[CustomServerMod] Native request redirected to configured server.\n")
        end
    end
end

local function installHooks()
    for _, name in ipairs({"CreateHttpRequestPOST", "CreateHttpRequestGET"}) do
        if not hooks[name] then
            local ok, pre, post = pcall(RegisterHook,
                "/Script/WebCommunication.WebCommunicationBPLibrary:" .. name, redirect)
            if ok and pre and post then
                hooks[name] = {pre, post}
                print("[CustomServerMod] Request hook ready: " .. name .. ".\n")
            end
        end
    end
end

local function updateExisting()
    installHooks()
    -- FindFirstOf excludes defaults. Do not retain a UObject across streaming.
    local manager = FindFirstOf("onlineManager_C")
    if manager and manager:IsValid() then
        if asString(manager.serverAdress) ~= endpoint then
            manager.serverAdress = endpoint
        end
        if not reportedInstance then
            reportedInstance = true
            print("[CustomServerMod] Existing onlineManager configured.\n")
        end
    end
end

-- Native /Script hooks run before requests, including the first login. An
-- object-construction notification alone misses actors created before Lua mods.
installHooks()
ExecuteInGameThread(updateExisting)
LoopInGameThreadWithDelay(1000, updateExisting)
print("[CustomServerMod] Loaded; waiting for request hooks and onlineManager.\n")
