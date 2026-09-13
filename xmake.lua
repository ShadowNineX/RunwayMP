set_xmakever("2.9.3")

-- Global definitions and compiler flags for Windows / MSVC
add_defines("WINVER=0x0A00", "_WIN32_WINNT=0x0A00", "WIN32", "_WINDOWS")
add_cxflags("/utf-8")
-- The public v3.0.1 DLL and the mod must use the same release CRT.
set_runtimes("MD")

-- Local fixes for PolyHook's Unreal macro conflicts and raw_pdb's missing install target.
-- Glaze uses the standard xmake repository.
add_repositories("local-repo tools/xmake-packages")

-- RunwayMP targets exactly the public UE4SS v3.0.1 release source.  The
-- runtime DLL is deliberately not part of this project or its package: users
-- install the official UE4SS release themselves.
local ue4ss_root = "SDK/RE-UE4SS"
local ue4ss_commit = "d935b5b23bac03b65c14ae38382b02007204cc2e"
local ue4ss_build_dir = "build/ue4ss-v3.0.1"
local ue4ss_lib_dir = path.join(ue4ss_build_dir, "Output/Game__Shipping__Win64/bin")
local function runway_runtime()
    -- The official v3.0.1 release runtime always uses the dynamic release CRT.
    return "MD"
end

if not os.isdir(ue4ss_root) then
    raise("Missing UE4SS submodule. Run: git submodule update --init --recursive")
end

-- JSON version used by RunwayMP's client and operator helper.
add_requires("glaze v6.4.0", { override = true, configs = { runtimes = runway_runtime() } })

-- Dependencies
add_requires("enet", { configs = { runtimes = runway_runtime() } })

-- v3.0.1 predates UE4SS's xmake build. Derive an import library from the
-- checksum-verified official runtime when necessary. This never copies
-- UE4SS.dll into dist or a game.
target("UE4SSSdk")
    set_kind("phony")
    set_default(false)
    before_build(function ()
        local current = os.iorunv("git", {"-C", ue4ss_root, "rev-parse", "HEAD"}):trim()
        if current ~= ue4ss_commit then
            raise("UE4SS SDK must be pinned to v3.0.1 (" .. ue4ss_commit .. "), found " .. current)
        end

        os.vrunv("pwsh", {
            "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
            path.join(os.projectdir(), "tools", "build-ue4ss-sdk.ps1"),
        })
    end)

-- RunwayMP Mod Target
target("RunwayMP")
    set_kind("shared")
    set_languages("cxx23")
    add_deps("UE4SSSdk")
    add_packages("enet", "glaze")
    add_links("UE4SS", "ws2_32", "winmm", "winhttp", "bcrypt")
    add_linkdirs(ue4ss_lib_dir)

    add_includedirs("src")
    add_includedirs("SDK/Runway-CXX-Headers")
    add_includedirs(path.join(ue4ss_root, "UE4SS/include"))
    add_includedirs(path.join(ue4ss_root, "UE4SS/generated_include"))
    -- UE4SS v3.0.1's public GUI headers include TextEditor.h. It is supplied
    -- by the tag's CMake FetchContent graph and remains a build-only cache.
    add_includedirs("build/ue4ss-v3.0.1-vs18/_deps/imguitextedit-src")
    add_includedirs("build/ue4ss-v3.0.1-vs18/_deps/imgui-src")
    add_includedirs("SDK/RE-UE4SS/deps/first/DynamicOutput/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/File/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Constructs/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Function/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Helpers/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Input/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/JSON/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/LuaMadeSimple/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/LuaRaw/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/generated_include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal/Core")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal/CoreUObject")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal/Engine")

    add_files(
        "src/dllmain.cpp",
        "src/Network/NetworkManager.cpp",
        "src/Network/PlatformClient.cpp",
        "src/Network/ContentCache.cpp",
        "src/Network/SteamIdentity.cpp",
        "src/Mod/RunwayMod.cpp",
        "src/Mod/UI/MenuManager.cpp",
        "src/Mod/UI/NativeMenu.cpp",
        "src/Mod/Game/EntityManager.cpp",
        "src/Mod/Game/VehicleVisuals.cpp",
        "src/Mod/Game/VehicleCollision.cpp",
        "src/Mod/Game/LevelStateSync.cpp",
        "src/RunwayMP.def"
    )

    after_build(function (target)
        local dist_dir = path.join(os.projectdir(), "dist")
        local mod_dlls_dir = path.join(os.projectdir(), "dist/Mods/RunwayMP/dlls")
        local mod_scripts_dir = path.join(os.projectdir(), "dist/Mods/RunwayMP/Scripts")
        os.mkdir(dist_dir)
        os.mkdir(mod_dlls_dir)
        os.mkdir(mod_scripts_dir)
        os.cp(target:targetfile(), path.join(dist_dir, path.filename(target:targetfile())))
        os.cp(target:targetfile(), path.join(mod_dlls_dir, path.filename(target:targetfile())))
        os.cp(target:targetfile(), path.join(mod_dlls_dir, "main.dll"))
        if os.isfile(path.join(os.projectdir(), "src/Mod/main.lua")) then
            os.cp(path.join(os.projectdir(), "src/Mod/main.lua"), path.join(mod_scripts_dir, "main.lua"))
        end
        io.writefile(path.join(os.projectdir(), "dist/Mods/RunwayMP/enabled.txt"), "")
    end)

-- Exercises the production client against a real local relay, without Unreal.
target("NetworkSmoke")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_packages("enet")
    add_includedirs("src")
    add_files("tests/network_smoke.cpp", "src/Network/NetworkManager.cpp")
    add_links("ws2_32", "winmm")

target("NativeMenuTextTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_files("tests/native_menu_text.cpp")

target("RemoteMotionTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_files("tests/remote_motion.cpp")

-- Operator-only helper. It dynamically loads a separately provisioned Steam
-- runtime and is deliberately excluded from the client mod/package.
target("SteamAuthHelper")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_packages("glaze")
    add_files("tools/steam-auth/main.cpp")

target("PlatformClientTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_files("tests/platform_client.cpp", "src/Network/PlatformClient.cpp")
    add_links("winhttp")

target("ContentCacheTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_packages("glaze")
    add_files("tests/content_cache.cpp", "src/Network/ContentCache.cpp")
    add_links("winhttp", "bcrypt")

-- Test-only Steam API shim. It is emitted into an isolated test directory and
-- is never an input to the mod packaging target.
target("SteamIdentityFakeApi")
    set_kind("shared")
    set_default(false)
    set_languages("cxx23")
    set_basename("steam_api64")
    set_targetdir(path.join("$(buildir)", "steam-identity-tests"))
    add_files("tests/steam_identity_fake.cpp")

target("SteamIdentityTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    set_targetdir(path.join("$(buildir)", "steam-identity-tests"))
    add_deps("SteamIdentityFakeApi")
    add_includedirs("src")
    add_files("tests/steam_identity.cpp", "src/Network/SteamIdentity.cpp")
